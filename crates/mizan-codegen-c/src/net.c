/* ---------- networking: `Net`, `TcpListener`, `TcpStream`, `UdpSocket` (docs/net.md) ----------
 *
 * A port of `mizan-eval/src/netcall.rs`. Every socket is non-blocking; an operation that would
 * block parks its task in the scheduler until the socket is ready (`mz_io_pause_r`, conc.c,
 * "waiting for descriptors") and then retries, exactly as the interpreter does. `connect` (name
 * resolution plus the handshake) runs on a helper thread that closes a pipe when it is done.
 * Error texts follow Rust's `std::io::Error` display (`<strerror> (os error N)`), so a native
 * program prints what `mizan run` prints. TLS streams (`std.tls`) share this file's buffering
 * and are implemented in `tls.c` over the `mizan-tls` C interface. */

/* UTF-8 helpers (no sockets involved, so the wasm target has them too). */
/* Rust's `String::from_utf8_lossy` over `n` bytes: each maximal invalid subpart becomes one
 * U+FFFD. */
static V mz_utf8_lossy(const unsigned char *s, int64_t n) {
    MzSB b; sb_init(&b);
    int64_t i = 0;
    while (i < n) {
        unsigned c = s[i];
        if (c < 0x80) { sb_ch(&b, (char)c); i++; continue; }
        int need; unsigned lo = 0x80, hi = 0xBF;
        if (c >= 0xC2 && c <= 0xDF) need = 1;
        else if (c == 0xE0) { need = 2; lo = 0xA0; }
        else if ((c >= 0xE1 && c <= 0xEC) || c == 0xEE || c == 0xEF) need = 2;
        else if (c == 0xED) { need = 2; hi = 0x9F; }
        else if (c == 0xF0) { need = 3; lo = 0x90; }
        else if (c >= 0xF1 && c <= 0xF3) need = 3;
        else if (c == 0xF4) { need = 3; hi = 0x8F; }
        else { sb_puts(&b, "\xEF\xBF\xBD"); i++; continue; }
        int64_t j = i + 1;
        int k = 0;
        for (; k < need && j < n; k++, j++) {
            unsigned d = s[j];
            if (d < lo || d > hi) break;
            lo = 0x80; hi = 0xBF;
        }
        if (k == need) sb_put(&b, (const char *)s + i, (size_t)(j - i));
        else sb_puts(&b, "\xEF\xBF\xBD");
        i = j;
    }
    return sb_done(&b);
}
BI(bytes_to_text_lossy) { UNUSED; if (r.t != T_BYTES) mz_nomethod("to_text_lossy", r, site); return mz_utf8_lossy(BYT(r)->p, BYT(r)->len); }
BI(bytes_slice_text) {
    UNUSED; BYTES_RECV("slice_text");
    int64_t lo = mz_toi(a0), hi = mz_toi(a1);
    if (lo < 0 || hi < lo || hi > B->len) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)B->len);
    const unsigned char *p = hi > lo ? B->p + lo : (const unsigned char *)"";
    if (mz_utf8_prefix(p, hi - lo) == hi - lo) return mz_str((const char *)p, hi - lo);
    return mz_utf8_lossy(p, hi - lo);
}

/* The NetError variants and the Datagram record, set by the generated program's init. */
enum { NE_DENIED, NE_REFUSED, NE_TIMEOUT, NE_BADADDR, NE_TOOLARGE, NE_CLOSED, NE_OTHER, NE_DATAGRAM, NE_N };
/* followed by the TlsError variants (tls.c) */
static const MzDesc *mz_net_desc[NE_N + 6];

#ifdef __wasm__
/* No sockets in WASI preview1: the wasm target rejects networking at compile time (M1205). */
static void mz_net_free(V v) { free(v.u.o); }
static void mz_net_show(MzSB *b, V v) { (void)v; sb_puts(b, "<net>"); }
#else

#if (defined(__unix__) || defined(__APPLE__)) && !defined(__wasm__)
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <sched.h>
#include <strings.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <signal.h>
#include <unistd.h>
#define MZ_NET 1
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif
#elif defined(MZ_WIN)
#define MZ_NET 1
#define MSG_NOSIGNAL 0
#define SHUT_WR SD_SEND
#endif

enum { MZ_FAKE_TCP, MZ_FAKE_UDP, MZ_FAKE_UNIX };
enum { NK_CAP, NK_LISTEN, NK_STREAM, NK_UDP, NK_TLSLISTEN, NK_TLS, NK_PIPE, NK_PROC };
/* `Net.fake()`: the network is its listeners and UDP sockets, and a connection is a connected
 * pair of sockets, so that everything done with a stream works as on the real network. A
 * listener waits on one end of another pair, through which `connect` sends it the server's end;
 * a UDP socket waits on such a pair too, for a byte for each datagram in its queue. */
typedef struct MzFake MzFake;
typedef struct MzDgram { struct MzDgram *next; int64_t len; char *from; char data[]; } MzDgram;
/* What `connect` sends a listener: the server's end and its two addresses. */
typedef struct { int fd; char *local, *peer; } MzFakeConn;
typedef struct MzFakeL {
    MzFake *net;
    char *host;
    int port, wake, room;
    int64_t pending; /* atomic */
    int udp; /* or FAKE_UNIX: `host` is the path */
    MzDgram *first, *last; /* a UDP socket's queue, under the lock */
} MzFakeL;
/* never freed; under the lock */
struct MzFake { MzFakeL **ls; int n, cap, ports, clients; };

typedef struct MzNet {
    MzObj h;
    int64_t id;
    int kind;
    int fd; /* -1 once closed */
    /* policy (a `Net`, and the one a UDP socket was made with) */
    char *phost;
    int pport, pnothing;
    /* bytes read but not yet consumed (`read_line` reads ahead) */
    char *buf;
    int64_t blen, bcap;
    int64_t timeout_ms; /* -1: wait for ever */
    int64_t until_ns;   /* the deadline: no operation goes on after it (-1: none) */
    void *tls;          /* a TLS session or server configuration (tls.c) */
    char using;         /* a system call is running on `fd`, so it must not be closed */
    MzFake *fake;       /* a `Net` of `Net.fake()` */
    MzFakeL *fl;        /* a listener or UDP socket of one */
    char *faddr[2];     /* the local and peer address of such a stream, or of a Unix socket */
    char unix_sock;     /* a Unix domain socket, or a fake one: port 0 */
    char *file;         /* what a listening one removes when it closes */
    char *root;         /* a `Net` of `under` */
    struct MzProc *proc; /* a child process (proc.c); `fd` is ready once it has ended */
} MzNet;
#define NET(v) ((MzNet *)(v).u.o)
/* Another task may close the socket while one uses it. */
static inline int mz_fd(const MzNet *n) { return __atomic_load_n(&n->fd, __ATOMIC_ACQUIRE); }
/* Each call on a descriptor is non-blocking and runs as `MZ_ON_FD`, which keeps another task from
 * closing it meanwhile (its number could be given to a new socket, which the call would then use).
 * Of a closed socket, `fd` is -1 and the call fails. */
#ifdef MZ_THREADS
static inline void mz_fd_hold(MzNet *n) { while (__atomic_test_and_set(&n->using, __ATOMIC_ACQUIRE)) sched_yield(); }
static inline void mz_fd_release(MzNet *n) { __atomic_clear(&n->using, __ATOMIC_RELEASE); }
#else
static inline void mz_fd_hold(MzNet *n) { (void)n; }
static inline void mz_fd_release(MzNet *n) { (void)n; }
#endif
#define MZ_ON_FD(n, fd, result, call) do { mz_fd_hold(n); (fd) = mz_fd(n); (result) = (call); int e_ = errno; mz_fd_release(n); errno = e_; } while (0)
static int64_t mz_net_next = 1; /* atomic: tasks of the parallel schedule open sockets */
static void mz_tls_free(MzNet *n);
static void mz_tls_destroy(MzNet *n);
static void mz_proc_free(MzNet *n);
static int mz_tls_close_blocked(MzNet *n);

static MzNet *mz_net_new(int kind, int fd) {
    MzNet *n = mz_galloc(sizeof *n);
    memset(n, 0, sizeof *n);
    n->h.rc = MZ_SHARED + 1; n->id = __atomic_fetch_add(&mz_net_next, 1, __ATOMIC_RELAXED); n->kind = kind; n->fd = fd; n->pport = -1; n->timeout_ms = -1; n->until_ns = -1;
    mz_got(mz_obj(T_NET, n));
    return n;
}
/* How many connections a listener holds that nothing has accepted yet, unless the program says
 * otherwise. The system may hold fewer (`somaxconn`). */
#define MZ_BACKLOG 1024
static void mz_net_close(MzNet *n) {
    if (n->kind == NK_TLS || n->kind == NK_TLSLISTEN) mz_tls_free(n);
#ifdef MZ_NET
    int fd = mz_fd(n);
    if (fd >= 0) {
        mz_lock();
        mz_fd_hold(n);
        __atomic_store_n(&n->fd, -1, __ATOMIC_RELEASE);
        mz_fd_release(n);
        mz_io_forget(fd);
        if (n->fl) {
            MzFakeL *l = n->fl;
            MzFake *f = l->net;
            for (int i = 0; i < f->n; i++)
                if (f->ls[i] == l) { f->ls[i] = f->ls[--f->n]; break; }
            /* connections nothing accepted end, datagrams nothing received are lost */
            MzFakeConn c;
            while (!l->udp && mz_sys_read(fd, &c, sizeof c) == (ssize_t)sizeof c) { mz_sys_close(c.fd); free(c.local); free(c.peer); }
            while (l->first) { MzDgram *d = l->first; l->first = d->next; free(d->from); free(d); }
            mz_sys_close(l->wake);
            free(l->host); free(l);
            n->fl = NULL;
        }
        if (n->file) { unlink(n->file); free(n->file); n->file = NULL; }
        mz_unlock();
        mz_sys_close(fd);
    }
#else
    n->fd = -1;
#endif
}
static void mz_net_free(V v) {
    MzNet *n = NET(v);
    mz_net_close(n);
    mz_tls_destroy(n);
    mz_proc_free(n);
    mz_gfree(n->phost); mz_gfree(n->buf); mz_gfree(n->faddr[0]); mz_gfree(n->faddr[1]); mz_gfree(n->root); mz_gfree(n);
}
static void mz_net_describe(MzSB *b, MzNet *n) {
    if (n->pnothing || (n->root && (n->phost || n->pport >= 0))) sb_puts(b, "nothing");
    else if (n->root) { sb_puts(b, "sockets under "); sb_puts(b, n->root); }
    else if (!n->phost && n->pport < 0) sb_puts(b, "any host");
    else if (n->phost && n->pport < 0) { sb_puts(b, "host "); sb_puts(b, n->phost); }
    else if (!n->phost) { sb_puts(b, "port "); sb_i64(b, n->pport); }
    else { sb_puts(b, n->phost); sb_ch(b, ':'); sb_i64(b, n->pport); }
}
static void mz_net_show(MzSB *b, V v) {
    MzNet *n = NET(v);
    switch (n->kind) {
    case NK_CAP: sb_puts(b, "<Net: "); mz_net_describe(b, n); sb_ch(b, '>'); return;
    case NK_LISTEN: sb_puts(b, "<tcp listener #"); break;
    case NK_STREAM: sb_puts(b, "<tcp stream #"); break;
    case NK_UDP: sb_puts(b, "<udp socket #"); break;
    case NK_TLSLISTEN: sb_puts(b, "<tls listener #"); break;
    case NK_PIPE: sb_puts(b, "<pipe #"); break;
    case NK_PROC: sb_puts(b, "<process #"); break;
    default: sb_puts(b, "<tls stream #"); break;
    }
    sb_i64(b, n->id); sb_ch(b, '>');
}
/* `sys.net`: a new capability that reaches any host, as each `sys.net` is in the interpreter. */
static V mz_net_sys(void) { return mz_obj(T_NET, mz_net_new(NK_CAP, -1)); }

static int mz_net_allows(MzNet *p, const char *host, int port) {
    return !p->pnothing && !p->root && (!p->phost || !strcasecmp(p->phost, host)) && (p->pport < 0 || p->pport == port);
}
/* `host:port` or `[v6]:port` (Rust's `rsplit_once(':')` and `u16::from_str`). */
static int mz_split_addr(const char *a, char **host, int *port) {
    const char *c = strrchr(a, ':');
    if (!c) return 0;
    const char *p = c + 1;
    if (*p == '+') p++;
    if (!*p) return 0;
    long v = 0;
    for (; *p; p++) {
        if (*p < '0' || *p > '9') return 0;
        v = v * 10 + (*p - '0');
        if (v > 65535) return 0;
    }
    const char *h = a;
    size_t hn = (size_t)(c - a);
    if (hn >= 2 && h[0] == '[' && h[hn - 1] == ']') { h++; hn -= 2; }
    if (!hn) return 0;
    *host = mz_galloc(hn + 1); memcpy(*host, h, hn); (*host)[hn] = 0;
    *port = (int)v;
    return 1;
}

static V mz_net_err(int k, V f) {
    if (!mz_net_desc[k]) { fflush(stdout); fputs("panic: internal error: std.net is not loaded\n", stderr); exit(1); }
    return mz_err(mz_agg(T_VAR, mz_net_desc[k], k == NE_CLOSED ? NULL : &f));
}
static V mz_net_errs(int k, const char *s) { return mz_net_err(k, mz_cstr(s)); }
static V mz_net_closed(void) { return mz_net_err(NE_CLOSED, MZ_UNIT); }
static V mz_net_denied(const char *target, MzNet *p) {
    MzSB b; sb_init(&b);
    sb_puts(&b, target); sb_puts(&b, " (this Net allows "); mz_net_describe(&b, p); sb_ch(&b, ')');
    return mz_net_err(NE_DENIED, sb_done(&b));
}
static V mz_net_timeout(const char *op) { return mz_net_errs(NE_TIMEOUT, op); }
/* Rust's `io::Error` display for an OS error. */
#define MZ_HAS_OS_ERR 1
static char *mz_os_err(int e) {
#ifdef MZ_WIN
    if (e >= 10000) { /* an error of Winsock */
        char t[1024];
        mz_win_error_text(e, t, sizeof t);
        return mz_fmt("%s (os error %d)", t, e);
    }
#endif
    return mz_fmt("%s (os error %d)", strerror(e), e);
}
/* `io_err(target, e)`: refused and timed out are their own variants. */
static V mz_net_io_err(const char *target, int e, const char *custom) {
    if (!custom && e == MZ_ECONNREFUSED) return mz_net_errs(NE_REFUSED, target);
    if (!custom && e == MZ_ETIMEDOUT) return mz_net_timeout(target);
    char *m = custom ? mz_dupstr(custom) : mz_os_err(e);
    char *s = mz_fmt("%s: %s", target, m);
    V v = mz_net_errs(NE_OTHER, s);
    free(m); free(s);
    return v;
}
static int64_t mz_net_count(V v, const char *site) {
    int64_t n = v.u.i;
    if (n < 0) mz_panicf(site, "byte count %lld is negative", (long long)n);
    return n;
}
/* The bytes of a `Bytes` argument, not copied: the caller holds the value while the task is
 * parked. Never NULL, since the TLS engine takes it as a slice. */
static const char *mz_net_data(V v, int64_t *len) {
    *len = BYT(v)->len;
    return BYT(v)->p ? (const char *)BYT(v)->p : "";
}
static V mz_net_text(const char *p, int64_t n) { return mz_utf8_lossy((const unsigned char *)p, n); }
static int64_t mz_dur_arg(V v) { return (v.t == T_DUR || v.t == T_INT) && v.u.i > 0 ? v.u.i : 0; }

/* The retry state of one blocking operation. */
/* `hard` is the socket's deadline: it ends an operation even while the socket has data. */
typedef struct { int64_t deadline, hard; } MzPoll;
static MzPoll mz_poll_for(MzNet *n) {
    MzPoll p = {n->timeout_ms >= 0 ? mz_now_ns() + n->timeout_ms * 1000000 : -1, n->until_ns};
    if (p.hard >= 0 && (p.deadline < 0 || p.hard < p.deadline)) p.deadline = p.hard;
    return p;
}
static int mz_past(const MzPoll *p) { return p->hard >= 0 && mz_now_ns() >= p->hard; }
/* `now + ms`, or -1 (never) if that does not fit. */
static int64_t mz_after_ms(int64_t ms) {
    int64_t now = mz_now_ns();
    return ms > (INT64_MAX - now) / 1000000 ? -1 : now + ms * 1000000;
}
#ifdef MZ_NET
/* Park this task until `fd`, which is `*at` unless another task has closed it, is ready for
 * `events`; 0 once the operation's timeout has passed. A cancellation or a deadlock report comes
 * back in `*fail` (when given) instead of panicking, for callers that must unwind foreign frames
 * first (tls.c). */
static int mz_io_pause_r(const char *what, const int *at, int fd, int events, MzPoll *p, const char *site, const char **fail) {
    mz_sched_init();
    char *w = mz_fmt("wait for %s (I/O)", what);
    /* the scheduler's state is under the parallel schedule's lock (a panic releases it) */
    mz_lock();
    /* an earlier deadline of the scopes around this task ends the wait with a panic instead */
    int64_t end = mz_task(mz_run_id)->end, until = p->deadline;
    if (until >= 0 && mz_now_ns() >= until && (end < 0 || until <= end)) { mz_unlock(); free(w); return 0; }
    if (__atomic_load_n(at, __ATOMIC_ACQUIRE) != fd) { mz_unlock(); free(w); return 1; }
    const char *e;
    if (mz_hdepth > 0 || !fail) {
        if (mz_hdepth > 0) mz_block_on(w, NULL, 0, until, site);
        e = mz_block_fd(w, NULL, 0, until, fd, events);
        if (e) mz_block_panic(e, site);
        mz_unlock();
        return 1;
    }
    e = mz_block_fd(w, NULL, 0, until, fd, events);
    mz_unlock();
    if (e) { *fail = e; return -1; }
    return 1;
}
static int mz_io_pause(const char *what, const int *at, int fd, int events, MzPoll *p, const char *site) {
    return mz_io_pause_r(what, at, fd, events, p, site, NULL);
}
#endif

#ifdef MZ_NET
#ifndef MZ_WIN
static void mz_set_nonblock(int fd, int on) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) fcntl(fd, F_SETFL, on ? fl | O_NONBLOCK : fl & ~O_NONBLOCK);
}
static void mz_set_noinherit(int fd) { fcntl(fd, F_SETFD, FD_CLOEXEC); }
#endif
static void mz_fd_setup(int fd, int stream) {
    mz_set_nonblock(fd, 1);
    mz_set_noinherit(fd);
    if (stream) { int one = 1; mz_sys_setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one); }
#ifdef SO_NOSIGPIPE
    /* no MSG_NOSIGNAL there: a write to a closed peer must fail, not kill the program */
    { int one = 1; mz_sys_setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one); }
#endif
}
/* Rust's `SocketAddr` display. */
static char *mz_sockaddr_text(const struct sockaddr *sa) {
    char ip[INET6_ADDRSTRLEN + 16];
    if (sa->sa_family == AF_INET) {
        const struct sockaddr_in *s = (const struct sockaddr_in *)sa;
        inet_ntop(AF_INET, &s->sin_addr, ip, sizeof ip);
        return mz_fmt("%s:%u", ip, (unsigned)ntohs(s->sin_port));
    }
    if (sa->sa_family == AF_INET6) {
        const struct sockaddr_in6 *s = (const struct sockaddr_in6 *)sa;
        inet_ntop(AF_INET6, &s->sin6_addr, ip, sizeof ip);
        if (s->sin6_scope_id) return mz_fmt("[%s%%%u]:%u", ip, (unsigned)s->sin6_scope_id, (unsigned)ntohs(s->sin6_port));
        return mz_fmt("[%s]:%u", ip, (unsigned)ntohs(s->sin6_port));
    }
    return mz_dupstr("");
}
/* Resolve `host:port` as Rust's `ToSocketAddrs` for `&str` does; NULL with `*err` set (a custom
 * message, or `*eno` for an OS error) on failure. */
static struct addrinfo *mz_resolve_as(const char *addr, int socktype, int flags, char **err, int *eno) {
    char *host; int port;
    *err = NULL; *eno = 0;
    if (!mz_split_addr(addr, &host, &port)) { *err = mz_dupstr("invalid socket address"); return NULL; }
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_socktype = socktype;
    hints.ai_flags = flags;
    char ps[8]; snprintf(ps, sizeof ps, "%d", port);
    int g = getaddrinfo(host, ps, &hints, &res);
    free(host);
    if (g) {
#ifdef MZ_WIN
        *eno = g; /* a Winsock error, which Rust shows as it is */
#else
        if (g == EAI_SYSTEM) *eno = errno;
        else *err = mz_fmt("failed to lookup address information: %s", gai_strerror(g));
#endif
        return NULL;
    }
    return res;
}
typedef struct { const char *addr; int socktype; char **err; int *eno; struct addrinfo *res; } MzResolve;
static void mz_resolve_now(void *p) { MzResolve *q = p; q->res = mz_resolve_as(q->addr, q->socktype, 0, q->err, q->eno); }
static struct addrinfo *mz_resolve(const char *addr, int socktype, char **err, int *eno) {
    /* an address in numbers asks nobody; a name may take long */
    struct addrinfo *res = mz_resolve_as(addr, socktype, AI_NUMERICHOST, err, eno);
    if (res) return res;
    free(*err);
    MzResolve q = {addr, socktype, err, eno, NULL};
    mz_far(mz_resolve_now, &q);
    return q.res;
}

/* ----- connect on a helper thread ----- */
/* `wake` is the write end of a pipe the thread closes once `state` is set; the task waits for the
 * read end, `rfd`, which it closes. */
typedef struct { char *addr; int64_t limit_ms; int fd, eno, rfd, wake; char *err; int state; /* 0 running, 1 done, 2 abandoned */ char unix_sock; char *found; /* the addresses of a lookup, one a line */ } MzConn;
enum { MZ_CONN_TCP, MZ_CONN_UNIX, MZ_CONN_LOOKUP };
#ifndef MZ_WIN
/* The address of the Unix socket `path`; 0 when it does not fit. */
static int mz_unix_addr(const char *path, struct sockaddr_un *sa) {
    memset(sa, 0, sizeof *sa);
    sa->sun_family = AF_UNIX;
    if (strlen(path) >= sizeof sa->sun_path) return 0;
    memcpy(sa->sun_path, path, strlen(path));
    return 1;
}
#endif
static int mz_connect_one(const struct addrinfo *ai, int64_t limit_ms, int *eno) {
    int fd = mz_sys_socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
    if (fd < 0) { *eno = errno; return -1; }
    mz_set_nonblock(fd, 1);
    if (mz_sys_connect(fd, ai->ai_addr, ai->ai_addrlen) == 0) return fd;
    if (!mz_in_progress(errno)) { *eno = errno; mz_sys_close(fd); return -1; }
    int64_t end = mz_now_ns() + limit_ms * 1000000;
    for (;;) {
        int64_t left = (end - mz_now_ns()) / 1000000;
        if (left <= 0) { *eno = MZ_ETIMEDOUT; mz_sys_close(fd); return -1; }
#ifdef MZ_WIN
        int r = mz_sys_wait_connect(fd, (int)(left > 1000000 ? 1000000 : left));
#else
        struct pollfd pf = {fd, POLLOUT, 0};
        int r = poll(&pf, 1, (int)(left > 1000000 ? 1000000 : left));
        if (r < 0 && errno == EINTR) continue;
#endif
        if (r == 0) { *eno = MZ_ETIMEDOUT; mz_sys_close(fd); return -1; }
        break;
    }
    int e = 0; socklen_t el = sizeof e;
    mz_sys_getsockopt(fd, SOL_SOCKET, SO_ERROR, &e, &el);
    if (e) { *eno = e; mz_sys_close(fd); return -1; }
    return fd;
}
static void *mz_conn_thread(void *p) {
    MzConn *c = p;
    char *err; int eno;
    struct addrinfo *res = NULL;
    int fd = -1;
    if (c->unix_sock == MZ_CONN_LOOKUP) {
        struct addrinfo hints;
        memset(&hints, 0, sizeof hints);
        hints.ai_socktype = SOCK_STREAM;
        err = NULL; eno = 0;
        struct addrinfo *list = NULL;
        int g = getaddrinfo(c->addr, NULL, &hints, &list);
#ifdef MZ_WIN
        if (g) eno = g;
#else
        if (g == EAI_SYSTEM) eno = errno;
        else if (g) err = mz_fmt("failed to lookup address information: %s", gai_strerror(g));
#endif
        else {
            /* plain memory: this thread has no part in the program's heap */
            size_t len = 0, count = 0;
            for (struct addrinfo *ai = list; ai; ai = ai->ai_next) count++;
            c->found = mz_galloc(count * 64 + 1);
            for (struct addrinfo *ai = list; ai; ai = ai->ai_next) {
                char text[64];
                const void *bits = ai->ai_family == AF_INET ? (const void *)&((struct sockaddr_in *)ai->ai_addr)->sin_addr
                                 : ai->ai_family == AF_INET6 ? (const void *)&((struct sockaddr_in6 *)ai->ai_addr)->sin6_addr : NULL;
                if (bits && inet_ntop(ai->ai_family, bits, text, sizeof text)) len += (size_t)snprintf(c->found + len, 64, "%s\n", text);
            }
            c->found[len] = 0;
            freeaddrinfo(list);
        }
#ifndef MZ_WIN /* refused when the program is built */
    } else if (c->unix_sock) {
        struct sockaddr_un sa;
        err = NULL; eno = 0;
        if (!mz_unix_addr(c->addr, &sa)) err = mz_dupstr("path must be shorter than SUN_LEN");
        else if ((fd = mz_sys_socket(AF_UNIX, SOCK_STREAM, 0)) < 0) eno = errno;
        else if (mz_sys_connect(fd, (struct sockaddr *)&sa, sizeof sa)) { eno = errno; mz_sys_close(fd); fd = -1; }
#endif
    } else res = mz_resolve(c->addr, SOCK_STREAM, &err, &eno);
    if (res) {
        err = mz_dupstr("the name resolved to no address");
        for (struct addrinfo *ai = res; ai; ai = ai->ai_next) {
            fd = mz_connect_one(ai, c->limit_ms, &eno);
            if (fd >= 0) break;
            free(err); err = NULL;
        }
        freeaddrinfo(res);
        if (fd >= 0) { free(err); err = NULL; }
    }
    c->fd = fd; c->eno = eno; c->err = err;
    int wake = c->wake;
    if (__atomic_exchange_n(&c->state, 1, __ATOMIC_ACQ_REL) == 2) {
        if (fd >= 0) mz_sys_close(fd);
        free(c->found); free(c->err); free(c->addr); free(c);
    }
    mz_sys_close(wake);
    return NULL;
}
static void mz_conn_abandon(MzConn *c) {
    mz_sys_close(c->rfd);
    if (__atomic_exchange_n(&c->state, 2, __ATOMIC_ACQ_REL) == 1) {
        if (c->fd >= 0) mz_sys_close(c->fd);
        free(c->found); free(c->err); free(c->addr); free(c);
    }
}
static int mz_fake_wild(const char *h) { return !strcmp(h, "0.0.0.0") || !strcmp(h, "::"); }
static int mz_fake_loopback(const char *h) { return !strcasecmp(h, "localhost") || !strcmp(h, "127.0.0.1") || !strcmp(h, "::1"); }
/* Whether a listener on `bound` takes connections to `host`. */
static int mz_fake_serves(const char *bound, const char *host) {
    return mz_fake_wild(bound) || !strcasecmp(bound, host) || (mz_fake_loopback(bound) && mz_fake_loopback(host));
}
static MzFakeL *mz_fake_find(MzFake *f, const char *host, int port, int any, int udp) {
    for (int i = 0; i < f->n; i++)
        if (f->ls[i]->udp == udp && f->ls[i]->port == port && (udp == MZ_FAKE_UNIX ? !strcmp(f->ls[i]->host, host) : any || mz_fake_serves(f->ls[i]->host, host))) return f->ls[i];
    return NULL;
}
static int mz_fake_pair(int *p) {
    if (mz_sys_socketpair(p)) return 0;
    mz_fd_setup(p[0], 0);
    mz_fd_setup(p[1], 0);
    return 1;
}
/* A `Result[TcpListener, NetError]`, or `Result[UdpSocket, NetError]`. */
static V mz_fake_listen(MzNet *net, const char *addr, const char *host, int port, int64_t backlog, int udp) {
    MzFake *f = net->fake;
    int p[2];
    mz_lock();
    if ((port || udp == MZ_FAKE_UNIX) && mz_fake_find(f, host, port, mz_fake_wild(host), udp)) {
        mz_unlock();
        char *m = mz_fmt("%s: address already in use", addr);
        V v = mz_net_errs(NE_OTHER, m); free(m);
        return v;
    }
    while (!port && udp != MZ_FAKE_UNIX) {
        int next = 49152 + f->ports++ % 16000;
        if (!mz_fake_find(f, host, next, mz_fake_wild(host), udp)) port = next;
    }
    if (!mz_fake_pair(p)) { int e = errno; mz_unlock(); return mz_net_io_err(addr, e, NULL); }
    MzFakeL *l = mz_galloc(sizeof *l);
    memset(l, 0, sizeof *l);
    l->net = f; l->host = mz_dupstr(host); l->port = port; l->wake = p[1]; l->udp = udp; l->room = backlog < 128 ? (int)backlog : 128;
    if (udp == MZ_FAKE_UNIX) l->room = 128;
    if (f->n == f->cap) { f->cap = f->cap ? f->cap * 2 : 8; f->ls = mz_grealloc(f->ls, (size_t)f->cap * sizeof *f->ls); }
    f->ls[f->n++] = l;
    mz_unlock();
    MzNet *n = mz_net_new(udp == MZ_FAKE_UDP ? NK_UDP : NK_LISTEN, p[0]);
    n->fl = l;
    n->unix_sock = udp == MZ_FAKE_UNIX;
    if (udp == MZ_FAKE_UDP) { n->phost = net->phost ? mz_dupstr(net->phost) : NULL; n->pport = net->pport; n->pnothing = net->pnothing; }
    return mz_ok(mz_obj(T_NET, n));
}
/* The address a peer sees for `host`: there is one machine, so a wildcard and `localhost` are
 * its loopback address. */
static char *mz_fake_addr(const char *host, int port) {
    if (!strcasecmp(host, "localhost") || mz_fake_wild(host)) host = "127.0.0.1";
    return mz_fmt(strchr(host, ':') ? "[%s]:%d" : "%s:%d", host, port);
}
/* Queue a connection at `l`, whose accepting end gets the addresses `local` and `peer` (taken
 * over): the other end, or -1. Under the lock. */
static int mz_fake_queue(MzFakeL *l, char *local, char *peer) {
    int p[2];
    if (l && __atomic_load_n(&l->pending, __ATOMIC_ACQUIRE) < l->room && mz_fake_pair(p)) {
        MzFakeConn c = {p[1], local, peer};
        if (mz_sys_write(l->wake, &c, sizeof c) == (ssize_t)sizeof c) {
            __atomic_fetch_add(&l->pending, 1, __ATOMIC_ACQ_REL);
            return p[0];
        }
        mz_sys_close(p[0]); mz_sys_close(p[1]);
    }
    free(local); free(peer);
    return -1;
}
/* The client's end of a new connection with its addresses in `addrs`, or -1 with the Result.Err
 * in `*out`. */
static int mz_fake_connect(MzFake *f, const char *addr, const char *host, int port, V *out, char **addrs) {
    mz_lock();
    int from = 32768 + f->clients % 16000;
    MzFakeL *l = mz_fake_find(f, host, port, 0, MZ_FAKE_TCP);
    int fd = l ? mz_fake_queue(l, mz_fake_addr(host, port), mz_fake_addr(host, from)) : -1;
    if (fd >= 0) {
        f->clients++;
        addrs[0] = mz_fake_addr(host, from);
        addrs[1] = mz_fake_addr(host, port);
    }
    mz_unlock();
    if (fd < 0) *out = mz_net_errs(NE_REFUSED, addr);
    return fd;
}
/* `accept` for a fake listener, whose descriptor `lfd` is held. */
static int mz_fake_take(MzNet *n, int lfd, char **addrs) {
    MzFakeConn c;
    if (lfd < 0) { errno = EBADF; return -1; }
    ssize_t k = mz_sys_read(lfd, &c, sizeof c);
    if (k != (ssize_t)sizeof c) { if (k >= 0) errno = EAGAIN; return -1; }
    __atomic_fetch_sub(&n->fl->pending, 1, __ATOMIC_ACQ_REL);
    if (addrs) { addrs[0] = c.local; addrs[1] = c.peer; }
    else { free(c.local); free(c.peer); }
    return c.fd;
}
/* `send_to` on a UDP socket of a fake network. Like UDP, it does not say whether anything
 * received the datagram: without a socket at the address, or with 128 queued, it is lost. */
static V mz_fake_send(MzNet *n, const char *addr, const char *host, int port, const char *data, int64_t len) {
    if (len > 65507) {
        char *m = mz_fmt("%s: the datagram is larger than 65507 bytes", addr);
        V v = mz_net_errs(NE_OTHER, m); free(m);
        return v;
    }
    mz_lock();
    if (mz_fd(n) < 0) { mz_unlock(); return mz_net_closed(); }
    MzFakeL *l = mz_fake_find(n->fl->net, host, port, 0, MZ_FAKE_UDP);
    if (l && l->pending < 128 && mz_sys_write(l->wake, "", 1) == 1) {
        MzDgram *d = mz_galloc(sizeof *d + (size_t)len);
        d->next = NULL; d->len = len;
        d->from = mz_fake_addr(mz_fake_wild(n->fl->host) ? host : n->fl->host, n->fl->port);
        if (len) memcpy(d->data, data, (size_t)len);
        if (l->first) l->last->next = d; else l->first = d;
        l->last = d;
        l->pending++;
    }
    mz_unlock();
    return mz_ok(mz_int(len));
}
/* The next datagram of a fake socket whose descriptor `fd` is held, or NULL with errno. */
static MzDgram *mz_fake_recv(MzNet *n, int fd) {
    char byte;
    if (fd < 0) { errno = EBADF; return NULL; }
    ssize_t k = mz_sys_read(fd, &byte, 1);
    if (k != 1) { if (k >= 0) errno = EAGAIN; return NULL; }
    mz_lock();
    MzDgram *d = n->fl->first;
    if (d) { n->fl->first = d->next; n->fl->pending--; }
    mz_unlock();
    if (!d) errno = EAGAIN;
    return d;
}
/* Connect to `addr` (a path, or a name to look up, by `kind`) on a thread of its own and wait
 * for it: the finished `MzConn`, the caller's to free, or NULL with the Result.Err in `*out`. */
static MzConn *mz_conn_run(const char *addr, int kind, int64_t limit_ms, const char *site, V *out, const char **fail) {
    MzConn *c = mz_galloc(sizeof *c);
    memset(c, 0, sizeof *c);
    c->addr = mz_dupstr(addr); c->limit_ms = limit_ms; c->fd = -1; c->unix_sock = (char)kind;
    int done[2];
    if (mz_sys_pipe(done)) {
        int e = errno;
        free(c->addr); free(c);
        *out = mz_net_io_err(addr, e, NULL);
        return NULL;
    }
    mz_set_noinherit(done[0]);
    mz_set_noinherit(done[1]);
    c->rfd = done[0]; c->wake = done[1];
    pthread_t th;
    pthread_attr_t at;
    pthread_attr_init(&at);
    pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&at, (size_t)1 << 20);
    if (pthread_create(&th, &at, mz_conn_thread, c)) {
        pthread_attr_destroy(&at);
        mz_sys_close(done[0]); mz_sys_close(done[1]);
        free(c->addr); free(c);
        char *m = mz_fmt("%s: the connecting thread failed", addr);
        *out = mz_net_errs(NE_OTHER, m); free(m);
        return NULL;
    }
    pthread_attr_destroy(&at);
    /* the limit bounds the whole of it, name resolution included */
    MzPoll poll = {mz_after_ms(limit_ms), -1};
    int rfd = done[0];
    char *what = mz_fmt(kind == MZ_CONN_LOOKUP ? "look up %s" : "connect to %s", addr);
    while (__atomic_load_n(&c->state, __ATOMIC_ACQUIRE) == 0) {
        /* an actor handler cannot block: this panics (the thread then frees `c` itself) */
        if (mz_hdepth > 0) { mz_conn_abandon(c); mz_io_pause(what, &rfd, rfd, POLLIN, &poll, site); }
        const char *e = NULL;
        int r = mz_io_pause_r(what, &rfd, rfd, POLLIN, &poll, site, &e);
        if (!r) {
            free(what);
            mz_conn_abandon(c);
            *out = mz_net_timeout(addr);
            return NULL;
        }
        if (r < 0) {
            free(what);
            mz_conn_abandon(c);
            if (fail) { *fail = e; return NULL; }
            mz_block_panic(e, site);
        }
    }
    free(what);
    mz_sys_close(rfd);
    return c;
}
/* The socket, or -1 with the Result.Err in `*out`. */
static int mz_connect_thread(const char *addr, int unix_sock, int64_t limit_ms, const char *site, V *out, const char **fail) {
    MzConn *c = mz_conn_run(addr, unix_sock, limit_ms, site, out, fail);
    if (!c) return -1;
    int fd = c->fd;
    if (fd < 0) *out = mz_net_io_err(addr, c->eno, c->err);
    free(c->err); free(c->addr); free(c);
    if (fd >= 0) mz_fd_setup(fd, !unix_sock);
    return fd;
}
/* Check the policy, resolve and connect: the socket, or -1 with the Result.Err in `*out`. A
 * cancellation comes back in `*fail` when given. */
static int mz_connect_tcp(MzNet *p, const char *addr, int64_t limit_ms, const char *site, V *out, const char **fail, char **addrs) {
    char *host; int port;
    if (!mz_split_addr(addr, &host, &port)) { *out = mz_net_errs(NE_BADADDR, addr); return -1; }
    int ok = mz_net_allows(p, host, port);
    if (ok && p->fake) {
        int fd = mz_fake_connect(p->fake, addr, host, port, out, addrs);
        free(host);
        return fd;
    }
    free(host);
    if (!ok) { *out = mz_net_denied(addr, p); return -1; }
    return mz_connect_thread(addr, 0, limit_ms, site, out, fail);
}
/* `TcpListener::bind` / `UdpSocket::bind`: -1 with errno or a custom message in `*err`. */
static int mz_bind(const char *addr, int socktype, int backlog, char **err, int *eno) {
    struct addrinfo *res = mz_resolve(addr, socktype, err, eno);
    if (!res) return -1;
    int fd = -1;
    *err = mz_dupstr("could not resolve to any addresses");
    for (struct addrinfo *ai = res; ai; ai = ai->ai_next) {
        fd = mz_sys_socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (fd < 0) { *eno = errno; free(*err); *err = NULL; continue; }
#ifndef MZ_WIN /* there it lets another socket take the port over */
        if (socktype == SOCK_STREAM) { int one = 1; setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one); }
#endif
        if (mz_sys_bind(fd, ai->ai_addr, ai->ai_addrlen) == 0 && (socktype != SOCK_STREAM || mz_sys_listen(fd, backlog) == 0)) break;
        *eno = errno; free(*err); *err = NULL;
        mz_sys_close(fd); fd = -1;
    }
    freeaddrinfo(res);
    if (fd >= 0) { free(*err); *err = NULL; mz_fd_setup(fd, 0); }
    return fd;
}
static int mz_accept_fd(MzNet *n, const char *site, V *out, const char **fail, char **addrs) {
    MzPoll p = mz_poll_for(n);
    for (;;) {
        if (mz_fd(n) < 0) { *out = mz_net_closed(); return -1; }
        if (mz_past(&p)) { *out = mz_net_timeout("accept"); return -1; }
        int lfd, fd;
        MZ_ON_FD(n, lfd, fd, n->fl ? mz_fake_take(n, lfd, addrs) : mz_sys_accept(lfd, NULL, NULL));
        if (fd >= 0) {
            mz_fd_setup(fd, !n->unix_sock);
            if (n->unix_sock && !n->fl && addrs) { addrs[0] = mz_dupstr(n->faddr[0]); addrs[1] = mz_dupstr(""); }
            return fd;
        }
        if (lfd < 0) continue;
        if (mz_would_block(errno)) {
            int r = mz_io_pause_r("accept a TCP connection", &n->fd, lfd, POLLIN, &p, site, fail);
            if (r < 0) return -2;
            if (!r) { *out = mz_net_timeout("accept"); return -1; }
            continue;
        }
        if (errno == EINTR) continue;
        *out = mz_net_io_err("accept", errno, NULL);
        return -1;
    }
}
static char *mz_fd_addr(int fd, int peer) {
    struct sockaddr_storage ss; socklen_t sl = sizeof ss;
    if (fd < 0 || (peer ? mz_sys_getpeername(fd, (struct sockaddr *)&ss, &sl) : mz_sys_getsockname(fd, (struct sockaddr *)&ss, &sl))) return mz_dupstr("");
    return mz_sockaddr_text((struct sockaddr *)&ss);
}
static int mz_fd_port(int fd) {
    struct sockaddr_storage ss; socklen_t sl = sizeof ss;
    if (fd < 0 || mz_sys_getsockname(fd, (struct sockaddr *)&ss, &sl)) return 0;
    if (ss.ss_family == AF_INET) return ntohs(((struct sockaddr_in *)&ss)->sin_port);
    if (ss.ss_family == AF_INET6) return ntohs(((struct sockaddr_in6 *)&ss)->sin6_port);
    return 0;
}
#endif

/* ----- the stream buffer ----- */
static void mz_buf_add(MzNet *n, const char *p, int64_t k) {
    if (n->blen + k > n->bcap) {
        while (n->blen + k > n->bcap) n->bcap = n->bcap ? n->bcap * 2 : 8192;
        n->buf = mz_grealloc(n->buf, (size_t)n->bcap);
    }
    memcpy(n->buf + n->blen, p, (size_t)k);
    n->blen += k;
}
/* Take up to `k` buffered bytes into a new allocation (caller frees). */
static char *mz_buf_take(MzNet *n, int64_t k, int64_t *got) {
    if (k > n->blen) k = n->blen;
    char *p = mz_alloc((size_t)(k ? k : 1));
    memcpy(p, n->buf, (size_t)k);
    memmove(n->buf, n->buf + k, (size_t)(n->blen - k));
    n->blen -= k;
    *got = k;
    return p;
}
static int mz_tls_fill(MzNet *n, MzPoll *p, const char *site, V *out);
static int mz_tls_write(MzNet *n, const char *data, int64_t len, const char *site, V *out);
/* Read more bytes into the buffer: the count (0 at the end of the stream), or -1 with the
 * Result.Err in `*out`. */
static int64_t mz_fill(MzNet *n, MzPoll *p, const char *site, V *out) {
    if (n->kind == NK_TLS) return mz_tls_fill(n, p, site, out);
#ifdef MZ_NET
    char tmp[8192];
    for (;;) {
        if (mz_fd(n) < 0) { *out = mz_net_closed(); return -1; }
        if (mz_past(p)) { *out = mz_net_timeout("read"); return -1; }
        int fd;
        ssize_t k;
        MZ_ON_FD(n, fd, k, n->kind == NK_PIPE ? mz_sys_read(fd, tmp, sizeof tmp) : mz_sys_recv(fd, tmp, sizeof tmp, 0));
        if (k >= 0) { mz_buf_add(n, tmp, k); return k; }
        if (fd < 0) continue;
        if (mz_would_block(errno)) {
            if (!mz_io_pause(n->kind == NK_PIPE ? "read from a pipe" : "read from a TCP stream", &n->fd, fd, POLLIN, p, site)) { *out = mz_net_timeout("read"); return -1; }
            continue;
        }
        if (errno == EINTR) continue;
        *out = mz_net_io_err("read", errno, NULL);
        return -1;
    }
#else
    (void)p; (void)site;
    *out = mz_net_closed();
    return -1;
#endif
}
#ifdef MZ_NET
/* `write` that fails when the reader is gone, instead of ending the program with SIGPIPE. */
static ssize_t mz_pipe_write(int fd, const char *data, size_t len) {
#ifdef MZ_WIN
    ssize_t k = mz_sys_write(fd, data, len);
    /* the socket behind the pipe to a child that reads no more (proc.c) */
    if (k < 0 && (errno == WSAECONNRESET || errno == WSAECONNABORTED || errno == WSAESHUTDOWN)) errno = EPIPE;
    return k;
#else
    sigset_t pipe, old;
    sigemptyset(&pipe); sigaddset(&pipe, SIGPIPE);
    pthread_sigmask(SIG_BLOCK, &pipe, &old);
    ssize_t k = mz_sys_write(fd, data, len);
    if (k < 0 && errno == EPIPE) {
        sigset_t pending;
        int sig;
        sigpending(&pending);
        if (sigismember(&pending, SIGPIPE)) sigwait(&pipe, &sig);
        errno = EPIPE;
    }
    int e = errno;
    pthread_sigmask(SIG_SETMASK, &old, NULL);
    errno = e;
    return k;
#endif
}
#endif
static int mz_write_all(MzNet *n, const char *data, int64_t len, const char *site, V *out) {
    if (n->kind == NK_TLS) return mz_tls_write(n, data, len, site, out);
#ifdef MZ_NET
    MzPoll p = mz_poll_for(n);
    int64_t at = 0;
    while (at < len) {
        if (mz_fd(n) < 0) { *out = mz_net_closed(); return -1; }
        if (mz_past(&p)) { *out = mz_net_timeout("write"); return -1; }
        int fd;
        ssize_t k;
        MZ_ON_FD(n, fd, k, n->kind == NK_PIPE ? mz_pipe_write(fd, data + at, (size_t)(len - at)) : mz_sys_send(fd, data + at, (size_t)(len - at), MSG_NOSIGNAL));
        if (k < 0 && fd < 0) continue;
        if (k == 0) { *out = mz_net_closed(); return -1; }
        if (k > 0) { at += k; continue; }
        if (mz_would_block(errno)) {
            if (!mz_io_pause(n->kind == NK_PIPE ? "write to a pipe" : "write to a TCP stream", &n->fd, fd, POLLOUT, &p, site)) { *out = mz_net_timeout("write"); return -1; }
            continue;
        }
        if (errno == EINTR) continue;
        *out = mz_net_io_err("write", errno, NULL);
        return -1;
    }
    return 0;
#else
    (void)data; (void)len; (void)site;
    *out = mz_net_closed();
    return -1;
#endif
}

/* ----- `Net` ----- */
BI(net_only) {
    UNUSED;
    MzNet *p = NET(r), *n = mz_net_new(NK_CAP, -1);
    n->pport = p->pport; n->pnothing = p->pnothing; n->fake = p->fake; n->root = p->root ? mz_dupstr(p->root) : NULL;
    const char *h = a0.t == T_STR ? STR(a0)->s : "";
    if (p->phost && strcasecmp(p->phost, h)) { n->pnothing = 1; n->phost = mz_dupstr(p->phost); }
    else {
        n->phost = mz_dupstr(h);
        for (char *c = n->phost; *c; c++) if (*c >= 'A' && *c <= 'Z') *c = (char)(*c - 'A' + 'a');
    }
    return mz_obj(T_NET, n);
}
BI(net_only_port) {
    UNUSED;
    int64_t port = a0.u.i;
    if (port < 1 || port > 65535) mz_panicf(site, "port %lld is out of range 1..=65535", (long long)port);
    MzNet *p = NET(r), *n = mz_net_new(NK_CAP, -1);
    n->phost = p->phost ? mz_dupstr(p->phost) : NULL; n->pport = p->pport; n->pnothing = p->pnothing; n->fake = p->fake; n->root = p->root ? mz_dupstr(p->root) : NULL;
    if (p->pport >= 0 && p->pport != port) n->pnothing = 1;
    else n->pport = (int)port;
    return mz_obj(T_NET, n);
}
static V mz_net_stream(int fd) { return mz_obj(T_NET, mz_net_new(NK_STREAM, fd)); }
/* Give the stream of the `Ok` result `v` the addresses of a fake connection, if it is one. */
static void mz_net_addrs(V v, char **addrs, int unix_sock) {
    if (!addrs[0]) return;
    if (mz_is_var(v, VID_ERR)) { free(addrs[0]); free(addrs[1]); return; }
    MzNet *n = NET(mz_vf(v, 0));
    n->faddr[0] = addrs[0]; n->faddr[1] = addrs[1];
    n->unix_sock = (char)unix_sock;
}
static V mz_net_connect(V r, V a0, int64_t limit_ms, const char *site) {
#ifdef MZ_NET
    V e;
    char *addrs[2] = {NULL, NULL};
    int fd = mz_connect_tcp(NET(r), a0.t == T_STR ? STR(a0)->s : "", limit_ms, site, &e, NULL, addrs);
    if (fd < 0) return e;
    V v = mz_ok(mz_net_stream(fd));
    mz_net_addrs(v, addrs, 0);
    return v;
#else
    (void)r; (void)a0; (void)limit_ms;
    mz_panic(site, "networking needs a Unix system in native programs");
#endif
}
/* The addresses in `found`, one a line, each once. */
static V mz_addr_list(const char *found) {
    MzVec *all = mz_vec_new(0);
    for (const char *p = found; *p;) {
        const char *end = strchr(p, '\n');
        size_t n = end ? (size_t)(end - p) : strlen(p);
        int seen = 0;
        for (int64_t i = 0; i < all->len && !seen; i++) seen = (size_t)STR(all->a[i])->len == n && !memcmp(STR(all->a[i])->s, p, n);
        if (!seen) mz_vec_push(all, mz_str(p, (int64_t)n));
        p += n + (end != NULL);
    }
    return mz_ok(mz_obj(T_LIST, all));
}
BI(net_lookup) {
    UNUSED;
#ifdef MZ_NET
    MzNet *p = NET(r);
    const char *name = STR(a0)->s;
    size_t n = (size_t)STR(a0)->len;
    if (!n || n > 253 || strlen(name) != n) {
        MzSB b; sb_init(&b);
        sb_ch(&b, '`'); sb_put(&b, name, n); sb_puts(&b, "` is not a host name");
        return mz_net_err(NE_OTHER, sb_done(&b));
    }
    if (p->pnothing || p->root || (p->phost && strcasecmp(p->phost, name))) return mz_net_denied(name, p);
    if (p->fake) {
        unsigned char bits[16];
        if (inet_pton(AF_INET, name, bits) == 1 || inet_pton(AF_INET6, name, bits) == 1) return mz_addr_list(name);
        if (!strcasecmp(name, "localhost")) return mz_addr_list("127.0.0.1\n::1");
        return mz_net_io_err(name, 0, "failed to lookup address information: Name or service not known");
    }
    V e;
    MzConn *c = mz_conn_run(name, MZ_CONN_LOOKUP, 30000, site, &e, NULL);
    if (!c) return e;
    V v = c->found ? mz_addr_list(c->found) : mz_net_io_err(name, c->eno, c->err);
    free(c->found); free(c->err); free(c->addr); free(c);
    return v;
#else
    (void)r; (void)a0;
    mz_panic(site, "networking needs a Unix system in native programs");
#endif
}
BI(net_connect) { UNUSED; return mz_net_connect(r, a0, 30000, site); }
BI(net_connect_timeout) { UNUSED; int64_t d = mz_dur_arg(a1); return mz_net_connect(r, a0, d < 1 ? 1 : d, site); }
static V mz_net_bind(V r, V a0, int kind, int64_t backlog, const char *site) {
    if (backlog < 1) mz_panicf(site, "backlog %lld is not positive", (long long)backlog);
    const char *a = a0.t == T_STR ? STR(a0)->s : "";
    char *host; int port;
    if (!mz_split_addr(a, &host, &port)) return mz_net_errs(NE_BADADDR, a);
    int ok = mz_net_allows(NET(r), host, port);
#ifdef MZ_NET
    if (ok && NET(r)->fake) {
        V v = mz_fake_listen(NET(r), a, host, port, backlog, kind == NK_UDP);
        free(host);
        return v;
    }
#endif
    free(host);
    if (!ok) return mz_net_denied(a, NET(r));
#ifdef MZ_NET
    char *err; int eno;
    int fd = mz_bind(a, kind == NK_UDP ? SOCK_DGRAM : SOCK_STREAM, backlog > INT32_MAX ? INT32_MAX : (int)backlog, &err, &eno);
    if (fd < 0) { V e = mz_net_io_err(a, eno, err); free(err); return e; }
    MzNet *n = mz_net_new(kind, fd);
    if (kind == NK_UDP) { MzNet *p = NET(r); n->phost = p->phost ? mz_dupstr(p->phost) : NULL; n->pport = p->pport; n->pnothing = p->pnothing; }
    return mz_ok(mz_obj(T_NET, n));
#else
    (void)kind;
    mz_panic(site, "networking needs a Unix system in native programs");
#endif
}
BI(net_listen) { UNUSED; return mz_net_bind(r, a0, NK_LISTEN, MZ_BACKLOG, site); }
BI(net_listen_backlog) { return mz_net_bind(r, a0, NK_LISTEN, a1.u.i, site); }
BI(net_udp) { UNUSED; return mz_net_bind(r, a0, NK_UDP, MZ_BACKLOG, site); }

/* ----- every socket ----- */
BI(sock_set_timeout) { UNUSED; NET(r)->timeout_ms = mz_dur_arg(a0); return MZ_UNIT; }
BI(sock_clear_timeout) { UNUSED; NET(r)->timeout_ms = -1; return MZ_UNIT; }
BI(sock_set_deadline) { UNUSED; NET(r)->until_ns = mz_after_ms(mz_dur_arg(a0)); return MZ_UNIT; }
BI(sock_clear_deadline) { UNUSED; NET(r)->until_ns = -1; return MZ_UNIT; }
BI(sock_time_left) {
    UNUSED;
    int64_t until = NET(r)->until_ns;
    if (until < 0) return mz_none();
    int64_t left = until - mz_now_ns();
    return mz_some((V){.t = T_DUR, .u.i = left > 0 ? (left + 999999) / 1000000 : 0});
}
BI(net_monotonic) { UNUSED; return (V){.t = T_DUR, .u.i = mz_now_ns() / 1000000}; }
BI(sock_close) { UNUSED; if (NET(r)->kind != NK_CAP && !mz_tls_close_blocked(NET(r))) mz_net_close(NET(r)); return MZ_UNIT; }
static V mz_s_net_fake(V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    MzNet *n = mz_net_new(NK_CAP, -1);
    n->fake = mz_galloc(sizeof *n->fake);
    memset(n->fake, 0, sizeof *n->fake);
    return mz_obj(T_NET, n);
}
BI(sock_local_addr) {
    UNUSED;
#ifdef MZ_NET
    if (NET(r)->unix_sock) return mz_cstr(mz_fd(NET(r)) < 0 ? "" : NET(r)->fl ? NET(r)->faddr[0] ? NET(r)->faddr[0] : NET(r)->fl->host : NET(r)->faddr[0]);
    if (NET(r)->fl) {
        const MzFakeL *l = NET(r)->fl;
        char *a = mz_fmt(strchr(l->host, ':') ? "[%s]:%d" : "%s:%d", l->host, l->port);
        V v = mz_cstr(a); free(a);
        return v;
    }
    if (NET(r)->faddr[0]) return mz_cstr(mz_fd(NET(r)) < 0 ? "" : NET(r)->faddr[0]);
    char *s = mz_fd_addr(mz_fd(NET(r)), 0);
    V v = mz_cstr(s); free(s);
    return v;
#else
    return mz_cstr("");
#endif
}
BI(sock_port) {
    UNUSED;
#ifdef MZ_NET
    if (NET(r)->unix_sock) return mz_int(0);
    if (NET(r)->fl) return mz_int(NET(r)->fl->port);
    if (NET(r)->faddr[0]) return mz_int(mz_fd(NET(r)) < 0 ? 0 : atoi(strrchr(NET(r)->faddr[0], ':') + 1));
    return mz_int(mz_fd_port(mz_fd(NET(r))));
#else
    return mz_int(0);
#endif
}

/* ----- `TcpListener` and `TcpStream` ----- */
BI(tcpl_accept) {
    UNUSED;
#ifdef MZ_NET
    V e;
    char *addrs[2] = {NULL, NULL};
    int fd = mz_accept_fd(NET(r), site, &e, NULL, addrs);
    if (fd < 0) return e;
    V v = mz_ok(mz_net_stream(fd));
    mz_net_addrs(v, addrs, NET(r)->unix_sock);
    return v;
#else
    return mz_net_closed();
#endif
}
BI(tlsl_accept_tcp) { return mz_b_tcpl_accept(r, a0, a1, site); }
BI(tcp_peer_addr) {
    UNUSED;
#ifdef MZ_NET
    if (NET(r)->faddr[1]) return mz_cstr(mz_fd(NET(r)) < 0 ? "" : NET(r)->faddr[1]);
    char *s = mz_fd_addr(mz_fd(NET(r)), 1);
    V v = mz_cstr(s); free(s);
    return v;
#else
    return mz_cstr("");
#endif
}
static void mz_tls_shutdown(MzNet *n, const char *site);
BI(tcp_shutdown) {
    UNUSED;
    if (NET(r)->kind == NK_TLS) { mz_tls_shutdown(NET(r), site); return MZ_UNIT; }
#ifdef MZ_NET
    if (mz_fd(NET(r)) >= 0) mz_sys_shutdown(mz_fd(NET(r)), SHUT_WR);
#endif
    return MZ_UNIT;
}
/* Up to `k` buffered bytes as `Bytes`. A large read of the whole buffer takes the buffer itself,
 * so those bytes are held once. */
static V mz_take_bytes(MzNet *n, int64_t k) {
    if (k > n->blen) k = n->blen;
    if (k == n->blen && k >= 65536 && !mz_reg) {
        MzBytes *b = mz_bytes_new(k, 0);
        b->p = mz_grealloc(n->buf, (size_t)k);
        b->cap = k;
        n->buf = NULL; n->blen = n->bcap = 0;
        return mz_obj(T_BYTES, b);
    }
    V v = mz_bytes_from(n->buf, k);
    if (k) memmove(n->buf, n->buf + k, (size_t)(n->blen - k));
    n->blen -= k;
    return v;
}
BI(tcp_read) {
    UNUSED;
    MzNet *n = NET(r);
    int64_t k = mz_net_count(a0, site);
    MzPoll p = mz_poll_for(n);
    V e;
    if (n->blen == 0 && mz_fill(n, &p, site, &e) < 0) return e;
    return mz_ok(mz_take_bytes(n, k));
}
BI(tcp_read_exact) {
    UNUSED;
    MzNet *n = NET(r);
    int64_t k = mz_net_count(a0, site);
    MzPoll p = mz_poll_for(n);
    V e;
    while (n->blen < k) {
        int64_t got = mz_fill(n, &p, site, &e);
        if (got < 0) return e;
        if (got == 0) return mz_net_closed();
    }
    return mz_ok(mz_take_bytes(n, k));
}
static V mz_read_line(MzNet *n, int64_t max, const char *site) {
    MzPoll p = mz_poll_for(n);
    int64_t seen = 0;
    V e;
    for (;;) {
        char *nl = seen < n->blen ? memchr(n->buf + seen, '\n', (size_t)(n->blen - seen)) : NULL;
        if (nl) {
            int64_t i = nl - n->buf;
            if (i + 1 > max) return mz_net_err(NE_TOOLARGE, mz_int(max));
            int64_t got;
            char *line = mz_buf_take(n, i + 1, &got);
            got--;
            if (got > 0 && line[got - 1] == '\r') got--;
            V s = mz_net_text(line, got);
            free(line);
            return mz_ok(mz_some(s));
        }
        seen = n->blen;
        if (seen >= max) return mz_net_err(NE_TOOLARGE, mz_int(max));
        int64_t k = mz_fill(n, &p, site, &e);
        if (k < 0) return e;
        if (k == 0) {
            if (!n->blen) return mz_ok(mz_none());
            int64_t got;
            char *rest = mz_buf_take(n, n->blen, &got);
            V s = mz_net_text(rest, got);
            free(rest);
            return mz_ok(mz_some(s));
        }
    }
}
BI(tcp_read_line) { UNUSED; return mz_read_line(NET(r), 65536, site); }
BI(tcp_read_line_max) { UNUSED; return mz_read_line(NET(r), mz_net_count(a0, site), site); }
BI(tcp_read_rest) {
    UNUSED;
    MzNet *n = NET(r);
    int64_t max = mz_net_count(a0, site);
    MzPoll p = mz_poll_for(n);
    V e;
    for (;;) {
        if (n->blen > max) return mz_net_err(NE_TOOLARGE, mz_int(max));
        int64_t k = mz_fill(n, &p, site, &e);
        if (k < 0) return e;
        if (k == 0) break;
    }
    int64_t got;
    char *all = mz_buf_take(n, n->blen, &got);
    V s = mz_bytes_from(all, got);
    free(all);
    return mz_ok(s);
}
static V mz_tcp_write(V r, const char *data, int64_t len, const char *site) {
    V e;
    if (mz_write_all(NET(r), data, len, site, &e) < 0) return e;
    return mz_ok(MZ_UNIT);
}
BI(tcp_write) {
    UNUSED;
    int64_t len;
    const char *d = mz_net_data(a0, &len);
    return mz_tcp_write(r, d, len, site);
}
BI(tcp_write_text) { UNUSED; return mz_tcp_write(r, STR(a0)->s, STR(a0)->len, site); }

/* ----- `UdpSocket` ----- */
static V mz_udp_send(V r, const char *data, int64_t len, V to, const char *site) {
    MzNet *n = NET(r);
    const char *a = to.t == T_STR ? STR(to)->s : "";
    char *host; int port;
    if (!mz_split_addr(a, &host, &port)) return mz_net_errs(NE_BADADDR, a);
    int ok = mz_net_allows(n, host, port);
#ifdef MZ_NET
    if (ok && n->fl) {
        V v = mz_fake_send(n, a, host, port, data, len);
        free(host);
        return v;
    }
#endif
    free(host);
    if (!ok) return mz_net_denied(a, n);
#ifdef MZ_NET
    MzPoll p = mz_poll_for(n);
    char *err; int eno;
    struct addrinfo *res = mz_resolve(a, SOCK_DGRAM, &err, &eno);
    if (!res) { V e = mz_net_io_err(a, eno, err); free(err); return e; }
    for (;;) {
        if (mz_fd(n) < 0) { freeaddrinfo(res); return mz_net_closed(); }
        int fd;
        ssize_t k;
        MZ_ON_FD(n, fd, k, mz_sys_sendto(fd, data, (size_t)len, 0, res->ai_addr, res->ai_addrlen));
        if (k < 0 && fd < 0) continue;
        if (k >= 0) { freeaddrinfo(res); return mz_ok(mz_int(k)); }
        if (mz_would_block(errno)) {
            const char *fail = NULL;
            if (mz_hdepth > 0) freeaddrinfo(res); /* a handler cannot wait: the next call panics */
            int w = mz_io_pause_r("send a UDP datagram", &n->fd, fd, POLLOUT, &p, site, &fail);
            if (w > 0) continue;
            freeaddrinfo(res);
            if (w < 0) mz_block_panic(fail, site);
            return mz_net_timeout("send_to");
        }
        if (errno == EINTR) continue;
        int e = errno;
        freeaddrinfo(res);
        return mz_net_io_err(a, e, NULL);
    }
#else
    (void)data; (void)len;
    mz_panic(site, "networking needs a Unix system in native programs");
#endif
}
BI(udp_send_to) {
    UNUSED;
    int64_t len;
    const char *d = mz_net_data(a0, &len);
    return mz_udp_send(r, d, len, a1, site);
}
BI(udp_send_text_to) { UNUSED; return mz_udp_send(r, STR(a0)->s, STR(a0)->len, a1, site); }
BI(udp_recv_from) {
    UNUSED;
    MzNet *n = NET(r);
    int64_t max = mz_net_count(a0, site);
    if (max < 1) max = 1;
#ifdef MZ_NET
    MzPoll p = mz_poll_for(n);
    char *buf = mz_alloc((size_t)max);
    for (;;) {
        if (mz_fd(n) < 0) { free(buf); return mz_net_closed(); }
        struct sockaddr_storage ss; socklen_t sl = sizeof ss;
        int fd;
        ssize_t k;
        MzDgram *d = NULL;
        MZ_ON_FD(n, fd, k, n->fl ? ((d = mz_fake_recv(n, fd)) ? 0 : -1) : mz_sys_recvfrom(fd, buf, (size_t)max, 0, (struct sockaddr *)&ss, &sl));
        if (k < 0 && fd < 0) continue;
        if (k >= 0) {
            char *from;
            if (d) {
                k = d->len < max ? d->len : max;
                if (k) memcpy(buf, d->data, (size_t)k);
                from = d->from;
                free(d);
            } else from = mz_sockaddr_text((struct sockaddr *)&ss);
            if (!mz_net_desc[NE_DATAGRAM]) mz_panic(site, "internal error: std.net is not loaded");
            V f[3] = {mz_cstr(from), mz_bytes_from(buf, k), mz_net_text(buf, k)};
            free(from); free(buf);
            return mz_ok(mz_agg(T_REC, mz_net_desc[NE_DATAGRAM], f));
        }
        if (mz_would_block(errno)) {
            if (!mz_io_pause("receive a UDP datagram", &n->fd, fd, POLLIN, &p, site)) { free(buf); return mz_net_timeout("recv_from"); }
            continue;
        }
        if (errno == EINTR) continue;
        int e = errno;
        free(buf);
        return mz_net_io_err("recv_from", e, NULL);
    }
#else
    return mz_net_closed();
#endif
}
#endif /* !__wasm__ */
