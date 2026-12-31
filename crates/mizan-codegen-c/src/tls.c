/* ---------- TLS (std.tls) in native programs ----------
 *
 * A port of `mizan-eval/src/tlscall.rs` over the C interface of `mizan-tls`
 * (`mizan-codegen-c/tls/capi.rs`), a static library that `mizan build` links when the program
 * uses TLS (`MZ_TLS`). The TLS engine is the interpreter's, byte for byte; this side gives it
 * the non-blocking socket, parking the task in the scheduler while the socket would block. A
 * cancellation or an actor handler's block is not raised inside the engine (that would jump
 * over its frames): the callback fails, the engine returns, and the panic is raised here. */
#ifndef __wasm__
enum { TE_NET = NE_N, TE_CERT, TE_ALERT, TE_PROTO, TE_CONFIG, TE_CLIENTFAILED };

#if defined(MZ_TLS) && defined(MZ_NET)
typedef struct { void *ctx; int (*read)(void *, unsigned char *, size_t, size_t *); int (*write)(void *, const unsigned char *, size_t); } MztIo;
typedef struct { const unsigned char *p; size_t n; } MztBytes;
typedef struct { int kind, io; char *a, *b; } MztErr;
void mzt_str_free(char *);
void *mzt_client_new(int, const char *, size_t, const MztBytes *, size_t, MztErr *);
void mzt_client_free(void *);
void *mzt_connect(const void *, const char *, size_t, const MztIo *, MztErr *);
void *mzt_server_new(const char *, size_t, const char *, size_t, const MztBytes *, size_t, MztErr *);
void mzt_server_free(void *);
void *mzt_accept(const void *, const MztIo *, MztErr *);
int mzt_read(void *, const MztIo *, unsigned char **, size_t *, MztErr *);
void mzt_bytes_free(unsigned char *, size_t);
int mzt_write(void *, const MztIo *, const char *, size_t, MztErr *);
int mzt_close(void *, const MztIo *);
void mzt_session_free(void *, const MztIo *);
int mzt_info(const void *, int, char **);

/* The task side of one engine call. */
typedef struct {
    int fd;
    int events;       /* what the engine's last callback would block on */
    MzPoll *poll;
    const char *site, *what;
    V err;            /* code 1: a Result.Err(NetError) */
    const char *fail; /* code 2: a cancellation or deadlock report */
    int hblock;       /* code 2: an actor handler would block */
    int nowait;       /* for the close_notify sent when a stream is dropped */
} MzTlsIo;
static int mz_tls_wait(MzTlsIo *x) {
    if (x->nowait) return 1;
    if (mz_past(x->poll)) { x->err = mz_net_timeout(x->what); return 1; }
    if (mz_hdepth > 0) { x->hblock = 1; return 2; }
    int r = mz_io_pause_r(x->what, &x->fd, x->fd, x->events, x->poll, x->site, &x->fail);
    if (r < 0) return 2;
    if (!r) { x->err = mz_net_timeout(x->what); return 1; }
    return 0;
}
static int mz_tls_rd(void *c, unsigned char *buf, size_t n, size_t *got) {
    MzTlsIo *x = c;
    for (;;) {
        if (!x->nowait && mz_past(x->poll)) { x->err = mz_net_timeout(x->what); return 1; }
        ssize_t k = mz_sys_recv(x->fd, buf, n, 0);
        if (k >= 0) { *got = (size_t)k; return 0; }
        if (mz_would_block(errno)) { x->events = POLLIN; int w = mz_tls_wait(x); if (w) return w; continue; }
        if (errno == EINTR) continue;
        if (!x->nowait) x->err = mz_net_io_err("read", errno, NULL);
        return 1;
    }
}
static int mz_tls_wr(void *c, const unsigned char *data, size_t n) {
    MzTlsIo *x = c;
    size_t at = 0;
    while (at < n) {
        if (!x->nowait && mz_past(x->poll)) { x->err = mz_net_timeout(x->what); return 1; }
        ssize_t k = mz_sys_send(x->fd, data + at, n - at, MSG_NOSIGNAL);
        if (k == 0) { if (!x->nowait) x->err = mz_net_closed(); return 1; }
        if (k > 0) { at += (size_t)k; continue; }
        if (mz_would_block(errno)) { x->events = POLLOUT; int w = mz_tls_wait(x); if (w) return w; continue; }
        if (errno == EINTR) continue;
        if (!x->nowait) x->err = mz_net_io_err("write", errno, NULL);
        return 1;
    }
    return 0;
}
static MztIo mz_tls_io(MzTlsIo *x) { MztIo io = {x, mz_tls_rd, mz_tls_wr}; return io; }
/* Raise what a callback could not raise inside the engine. */
static void mz_tls_raise(MzTlsIo *x) {
    if (x->hblock) {
        MzSB b; sb_init(&b);
        sb_puts(&b, "panic: an actor handler cannot block: it would wait for "); sb_puts(&b, x->what); sb_puts(&b, " (I/O)\n"); sb_puts(&b, x->site);
        mz_die(&b);
    }
    if (x->fail) mz_block_panic(x->fail, x->site);
}
static int mz_tls_ctrl(MztErr *e, MzTlsIo *x) { return e->kind == 1 && (x->fail || x->hblock); }
static void mz_tls_errfree(MztErr *e) { mzt_str_free(e->a); mzt_str_free(e->b); }

static V mz_tls_err(int k, V *f) {
    if (!mz_net_desc[k]) { fflush(stdout); fputs("panic: internal error: std.tls is not loaded\n", stderr); exit(1); }
    return mz_err(mz_agg(T_VAR, mz_net_desc[k], f));
}
/* An established session. One task may read while another writes, so the session is never held
 * while a task is parked: the engine reads from the socket without waiting (it keeps what it has
 * of a record), and what it writes goes to `out`, which is sent to the socket afterwards. The
 * lock is for the parallel schedule, and no engine call waits under it. Closing frees `sess`;
 * the rest lives as long as the stream's value. */
typedef struct {
    void *sess;              /* NULL once closed */
    unsigned char *out;      /* records not yet sent; `sent` of `len` bytes have been */
    size_t sent, len, cap;
    int reading, writing, flushing; /* a task is in a read, a write, or sending `out` */
    int closing;             /* `close()` found no task in it: no other one gets in */
#ifdef MZ_THREADS
    pthread_mutex_t lk;
#endif
} MzTlsConn;
#ifdef MZ_THREADS
static void mz_tls_lk(MzTlsConn *c) { pthread_mutex_lock(&c->lk); }
static void mz_tls_ulk(MzTlsConn *c) { pthread_mutex_unlock(&c->lk); }
#else
static void mz_tls_lk(MzTlsConn *c) { (void)c; }
static void mz_tls_ulk(MzTlsConn *c) { (void)c; }
#endif
/* The connection and its buffer live as long as the stream's value, which other tasks use and
 * which may outlive the task that made it: they come from the global heap, never from a task's
 * region. */
static MzTlsConn *mz_tls_conn_new(void *sess) {
    MzTlsConn *c = mz_galloc(sizeof *c);
    memset(c, 0, sizeof *c);
    c->sess = sess;
#ifdef MZ_THREADS
    pthread_mutex_init(&c->lk, NULL);
#endif
    return c;
}

/* The socket as an established session sees it. */
typedef struct {
    MzTlsConn *c;
    int fd;
    int want;     /* the read would block */
    MzPoll *poll;
    V err;
} MzTlsSio;
static int mz_tls_srd(void *ctx, unsigned char *buf, size_t n, size_t *got) {
    MzTlsSio *x = ctx;
    for (;;) {
        if (mz_past(x->poll)) { x->err = mz_net_timeout("read from a TLS stream"); return 1; }
        ssize_t k = mz_sys_recv(x->fd, buf, n, 0);
        if (k >= 0) { *got = (size_t)k; return 0; }
        if (mz_would_block(errno)) { x->want = 1; return 1; }
        if (errno == EINTR) continue;
        x->err = mz_net_io_err("read", errno, NULL);
        return 1;
    }
}
static int mz_tls_swr(void *ctx, const unsigned char *data, size_t n) {
    MzTlsConn *c = ((MzTlsSio *)ctx)->c;
    if (c->len + n > c->cap) {
        size_t cap = c->cap ? c->cap : 4096;
        while (cap < c->len + n) cap *= 2;
        unsigned char *out = mz_galloc(cap);
        if (c->len) memcpy(out, c->out, c->len);
        mz_gfree(c->out);
        c->out = out;
        c->cap = cap;
    }
    if (n) memcpy(c->out + c->len, data, n);
    c->len += n;
    return 0;
}
static MztIo mz_tls_sio(MzTlsSio *x) { MztIo io = {x, mz_tls_srd, mz_tls_swr}; return io; }

/* The NetError inside a Result.Err. */
static V mz_err_inner(V e) { V x = mz_dup(mz_vf(e, 0)); mz_drop(e); return x; }
static V mz_tls_net(V e) { V f = mz_err_inner(e); return mz_tls_err(TE_NET, &f); }
static V mz_tls_config(const char *m) { V f = mz_cstr(m ? m : ""); return mz_tls_err(TE_CONFIG, &f); }
static V mz_cs(const char *s) { return mz_cstr(s ? s : ""); }
/* A failed client handshake, as the interpreter's `handshake_err` sorts it. */
static V mz_tls_handshake_err(MztErr *e, MzTlsIo *x) {
    V f[2];
    switch (e->kind) {
    case 1: return mz_tls_net(x->err);
    case 2: f[0] = mz_cs(e->a); f[1] = mz_cs(e->b); return mz_tls_err(TE_CERT, f);
    case 3: f[0] = mz_cs(e->a); return mz_tls_err(TE_ALERT, f);
    case 4: f[0] = mz_cs(e->a); f[1] = mz_cs(e->b); return mz_tls_err(TE_PROTO, f);
    default: return mz_tls_net(mz_net_closed());
    }
}
/* A failure after the handshake (`stream_err`): a Result.Err(NetError). */
static V mz_tls_stream_err(MztErr *e, MzTlsIo *x) {
    if (e->kind == 1) return x->err;
    if (e->kind == 5) return mz_net_closed();
    char *m = mz_fmt("tls: %s", e->a ? e->a : "");
    V v = mz_net_errs(NE_OTHER, m);
    free(m);
    return v;
}
/* `net_message`: the text of a NetError value, for `TlsClientFailed`. */
static char *mz_net_message(V v) {
    const MzDesc *d = mz_vd(v);
    if (d->n > 0 && mz_vf(v, 0).t == T_STR) return mz_fmt("%s (%s)", d->name, STR(mz_vf(v, 0))->s);
    return mz_dupstr(d->name);
}
static V mz_rec_get(V r, const char *name) {
    if (r.t != T_REC) return MZ_UNIT;
    MzAgg *a = AGG(r);
    for (int i = 0; i < a->d->n; i++) if (!strcmp(a->d->fnames[i], name)) return a->f[i];
    return MZ_UNIT;
}
/* The `alpn: List[String]` of a configuration. */
static MztBytes *mz_tls_alpn(V cfg, size_t *n) {
    V l = mz_rec_get(cfg, "alpn");
    int64_t k = l.t == T_LIST ? VEC(l)->len : 0, m = 0;
    MztBytes *b = mz_alloc(sizeof *b * (size_t)(k ? k : 1));
    for (int64_t i = 0; i < k; i++) {
        V s = VEC(l)->a[i];
        if (s.t != T_STR) continue;
        b[m].p = (const unsigned char *)STR(s)->s; b[m].n = (size_t)STR(s)->len; m++;
    }
    *n = (size_t)m;
    return b;
}
/* The string in `Some(s)` of an `Option[String]`, or NULL. */
static V *mz_opt_str(V o, V *one) {
    if (mz_is_var(o, VID_SOME) && mz_vf(o, 0).t == T_STR) { *one = mz_vf(o, 0); return one; }
    return NULL;
}

/* The engine's configuration for a `TlsClientConfig` (or none), or NULL with the
 * `Result.Err(TlsError)` in `*out`. */
static void *mz_tls_client_config(V cfg, int has_cfg, V *out) {
    V cas, *ca = has_cfg ? mz_opt_str(mz_rec_get(cfg, "ca_pem"), &cas) : NULL;
    size_t na = 0;
    MztBytes *alpn = has_cfg ? mz_tls_alpn(cfg, &na) : NULL;
    MztErr e = {0, 0, NULL, NULL};
    void *client = mzt_client_new(ca != NULL, ca ? STR(*ca)->s : NULL, ca ? (size_t)STR(*ca)->len : 0, alpn, na, &e);
    free(alpn);
    if (!client) { *out = mz_tls_config(e.a); mz_tls_errfree(&e); }
    return client;
}
/* `handshake_timeout` in milliseconds, or 30 s. */
static int64_t mz_tls_limit(V cfg, int has_cfg) {
    V o = has_cfg ? mz_rec_get(cfg, "handshake_timeout") : MZ_UNIT;
    if (!mz_is_var(o, VID_SOME)) return 30000;
    int64_t ms = mz_dur_arg(mz_vf(o, 0));
    return ms < 1 ? 1 : ms;
}
/* The client handshake on `fd`, which it owns from here, as `client`, which it frees; a
 * `Result[TlsStream, TlsError]`. */
static V mz_tls_client(void *client, int fd, const char *name, size_t nlen, int64_t end, const char *site) {
    MzPoll poll = {end, end};
    MzTlsIo x = {fd, 0, &poll, site, "TLS handshake", MZ_UNIT, NULL, 0, 0};
    MztIo io = mz_tls_io(&x);
    MztErr e = {0, 0, NULL, NULL};
    void *sess = mzt_connect(client, name, nlen, &io, &e);
    mzt_client_free(client);
    if (!sess) {
        mz_sys_close(fd);
        if (mz_tls_ctrl(&e, &x)) { mz_tls_errfree(&e); mz_tls_raise(&x); }
        V v = mz_tls_handshake_err(&e, &x);
        mz_tls_errfree(&e);
        return v;
    }
    MzNet *n = mz_net_new(NK_TLS, fd);
    n->tls = mz_tls_conn_new(sess);
    return mz_ok(mz_obj(T_NET, n));
}
static V mz_tls_connect(V r, V a0, V cfg, int has_cfg, const char *site) {
    const char *addr = a0.t == T_STR ? STR(a0)->s : "";
    char *host; int port;
    if (!mz_split_addr(addr, &host, &port)) return mz_tls_net(mz_net_errs(NE_BADADDR, addr));
    /* Before the configuration: what a `Net` does not allow is denied, whatever else is wrong. */
    if (!mz_net_allows(NET(r), host, port)) { free(host); return mz_tls_net(mz_net_denied(addr, NET(r))); }
    V err;
    void *client = mz_tls_client_config(cfg, has_cfg, &err);
    if (!client) { free(host); return err; }
    V sns, *sn = has_cfg ? mz_opt_str(mz_rec_get(cfg, "server_name"), &sns) : NULL;
    const char *fail = NULL;
    int64_t limit = mz_tls_limit(cfg, has_cfg);
    int64_t end = mz_after_ms(limit);
    char *addrs[2] = {NULL, NULL};
    int fd = mz_connect_tcp(NET(r), addr, limit, site, &err, &fail, addrs);
    if (fd < 0) {
        free(host); mzt_client_free(client);
        if (fail) mz_block_panic(fail, site);
        return mz_tls_net(err);
    }
    V v = mz_tls_client(client, fd, sn ? STR(*sn)->s : host, sn ? (size_t)STR(*sn)->len : strlen(host), end, site);
    mz_net_addrs(v, addrs, 0);
    free(host);
    return v;
}
/* The socket of a `TcpStream` that TLS takes over: the stream is closed to whoever else holds it
 * or waits on it. -1 if it was closed already. */
static int mz_tls_take_fd(MzNet *c) {
    mz_lock();
    mz_fd_hold(c);
    int fd = mz_fd(c);
    __atomic_store_n(&c->fd, -1, __ATOMIC_RELEASE);
    mz_fd_release(c);
    if (fd >= 0) mz_io_forget(fd);
    mz_unlock();
    return fd;
}
/* The new stream of an upgrade keeps the old one's timeout, deadline and fake addresses. */
static void mz_tls_keep_limits(V v, const MzNet *c) {
    if (mz_is_var(v, VID_ERR)) return;
    if (c->faddr[0]) {
        NET(mz_vf(v, 0))->faddr[0] = mz_dupstr(c->faddr[0]);
        NET(mz_vf(v, 0))->faddr[1] = mz_dupstr(c->faddr[1]);
        NET(mz_vf(v, 0))->unix_sock = c->unix_sock;
    }
    NET(mz_vf(v, 0))->timeout_ms = c->timeout_ms;
    NET(mz_vf(v, 0))->until_ns = c->until_ns;
}
/* `net.tls_upgrade(stream, server_name, config)`: the client side of TLS on a connection that is
 * already open, which it takes over whatever the result. */
static V mz_b_net_tls_upgrade(V r, V a0, V a1, V a2, const char *site) {
    (void)r;
    MzNet *c = NET(a0);
    int fd = mz_tls_take_fd(c);
    if (fd < 0) return mz_tls_net(mz_net_closed());
    /* What came before the handshake is not protected by it: whoever can write to the
     * connection could have put it there to pass for data from inside TLS. */
    if (c->blen) { c->blen = 0; mz_sys_close(fd); return mz_tls_config("the stream holds bytes that arrived before the handshake"); }
    V err;
    void *client = mz_tls_client_config(a2, 1, &err);
    if (!client) { mz_sys_close(fd); return err; }
    V sns, *sn = mz_opt_str(mz_rec_get(a2, "server_name"), &sns);
    V name = sn ? *sn : a1;
    int64_t end = mz_after_ms(mz_tls_limit(a2, 1));
    if (c->until_ns >= 0 && (end < 0 || c->until_ns < end)) end = c->until_ns;
    V v = mz_tls_client(client, fd, STR(name)->s, (size_t)STR(name)->len, end, site);
    mz_tls_keep_limits(v, c);
    return v;
}
BI(net_tls_connect) { UNUSED; return mz_tls_connect(r, a0, MZ_UNIT, 0, site); }
BI(net_tls_connect_with) { UNUSED; return mz_tls_connect(r, a0, a1, 1, site); }
BI(net_tls_listen) {
    UNUSED;
    const char *a = a0.t == T_STR ? STR(a0)->s : "";
    char *host; int port;
    if (!mz_split_addr(a, &host, &port)) return mz_tls_net(mz_net_errs(NE_BADADDR, a));
    int ok = mz_net_allows(NET(r), host, port);
    free(host);
    if (!ok) return mz_tls_net(mz_net_denied(a, NET(r)));
    if (NET(r)->fake) {
        char *m = mz_fmt("%s: the fake network has no TLS listener; listen, then upgrade each connection", a);
        V v = mz_tls_net(mz_net_errs(NE_OTHER, m)); free(m);
        return v;
    }
    V chain = mz_rec_get(a1, "cert_chain_pem"), key = mz_rec_get(mz_rec_get(a1, "key_pem"), "masked_secret"); /* a Secret */
    if (chain.t != T_STR || key.t != T_STR) return mz_tls_config("expected a TlsServerConfig");
    size_t na = 0;
    MztBytes *alpn = mz_tls_alpn(a1, &na);
    MztErr e = {0, 0, NULL, NULL};
    void *cfg = mzt_server_new(STR(chain)->s, (size_t)STR(chain)->len, STR(key)->s, (size_t)STR(key)->len, alpn, na, &e);
    free(alpn);
    if (!cfg) { V v = mz_tls_config(e.a); mz_tls_errfree(&e); return v; }
    char *err; int eno;
    int fd = mz_bind(a, SOCK_STREAM, MZ_BACKLOG, &err, &eno);
    if (fd < 0) { mzt_server_free(cfg); V v = mz_tls_net(mz_net_io_err(a, eno, err)); free(err); return v; }
    MzNet *n = mz_net_new(NK_TLSLISTEN, fd);
    n->tls = cfg;
    return mz_ok(mz_obj(T_NET, n));
}
/* The server handshake on `fd`, which it owns from here; a `Result[TlsStream, TlsError]`. */
static V mz_tls_server(void *cfg, int fd, int64_t end, const char *site) {
    char *peer = mz_fd_addr(fd, 1);
    MzPoll poll = {end, end};
    MzTlsIo x = {fd, 0, &poll, site, "TLS handshake", MZ_UNIT, NULL, 0, 0};
    MztIo io = mz_tls_io(&x);
    MztErr e = {0, 0, NULL, NULL};
    void *sess = mzt_accept(cfg, &io, &e);
    if (sess) {
        free(peer);
        MzNet *n = mz_net_new(NK_TLS, fd);
        n->tls = mz_tls_conn_new(sess);
        return mz_ok(mz_obj(T_NET, n));
    }
    mz_sys_close(fd);
    if (mz_tls_ctrl(&e, &x)) { free(peer); mz_tls_errfree(&e); mz_tls_raise(&x); }
    char *m;
    if (e.kind == 1) { V ne = mz_err_inner(x.err); m = mz_net_message(ne); mz_drop(ne); }
    else m = mz_dupstr(e.a ? e.a : "");
    mz_tls_errfree(&e);
    V f[2] = {mz_cstr(peer), mz_cstr(m)};
    free(peer); free(m);
    return mz_tls_err(TE_CLIENTFAILED, f);
}
BI(tlsl_accept) {
    UNUSED;
    MzNet *l = NET(r);
    V err;
    const char *fail = NULL;
    int fd = mz_accept_fd(l, site, &err, &fail, NULL);
    if (fd == -2) mz_block_panic(fail, site);
    if (fd < 0) return mz_tls_net(err);
    return mz_tls_server(l->tls, fd, mz_after_ms(30000), site);
}
/* The server side of TLS on a connection that is already open, which it takes over. */
BI(tlsl_upgrade) {
    UNUSED;
    MzNet *l = NET(r), *c = NET(a0);
    if (c->blen) return mz_tls_config("the stream has been read from already");
    int fd = mz_tls_take_fd(c);
    if (fd < 0) return mz_tls_net(mz_net_closed());
    V v = mz_tls_server(l->tls, fd, c->until_ns >= 0 ? c->until_ns : mz_after_ms(30000), site);
    mz_tls_keep_limits(v, c);
    return v;
}
static V mz_tls_busy_err(void) { return mz_net_errs(NE_OTHER, "the TLS stream is in use by another task"); }
/* Send what the engine has written. One task sends at a time: another leaves its records to it,
 * or with `must`, waits until they are on their way. 0 done; 1 failed, with `x->err`; 2 the
 * task must end (`mz_tls_raise`). Call without the lock. */
static int mz_tls_flush(MzTlsConn *c, MzTlsIo *x, int must) {
    for (;;) {
        mz_tls_lk(c);
        if (!c->flushing) break;
        mz_tls_ulk(c);
        if (!must) return 0;
        x->events = POLLOUT;
        int w = mz_tls_wait(x);
        if (w) return w;
    }
    c->flushing = 1;
    int r = 0;
    while (c->sent < c->len) {
        if (mz_past(x->poll)) { x->err = mz_net_timeout(x->what); r = 1; break; }
        ssize_t k = mz_sys_send(x->fd, c->out + c->sent, c->len - c->sent, MSG_NOSIGNAL);
        if (k > 0) { c->sent += (size_t)k; continue; }
        if (k == 0) { x->err = mz_net_closed(); r = 1; break; }
        if (mz_would_block(errno)) {
            mz_tls_ulk(c);
            x->events = POLLOUT;
            r = mz_tls_wait(x);
            mz_tls_lk(c);
            if (r) break;
            continue;
        }
        if (errno == EINTR) continue;
        x->err = mz_net_io_err("write", errno, NULL);
        r = 1;
        break;
    }
    if (c->sent == c->len) { mz_gfree(c->out); c->out = NULL; c->sent = c->len = c->cap = 0; }
    c->flushing = 0;
    mz_tls_ulk(c);
    return r;
}
static int mz_tls_fill(MzNet *n, MzPoll *p, const char *site, V *out) {
    MzTlsConn *c = n->tls;
    if (!c) { *out = mz_net_closed(); return -1; }
    mz_tls_lk(c);
    if (c->reading || c->closing) {
        int busy = c->reading;
        mz_tls_ulk(c);
        *out = busy ? mz_tls_busy_err() : mz_net_closed();
        return -1;
    }
    c->reading = 1;
    MzTlsIo x = {mz_fd(n), 0, p, site, "read from a TLS stream", MZ_UNIT, NULL, 0, 0};
    int result = -1, end = 0;
    while (!end) {
        /* the lock is held here */
        if (!c->sess) { *out = mz_net_closed(); break; }
        MzTlsSio sio = {c, x.fd, 0, p, MZ_UNIT};
        MztIo io = mz_tls_sio(&sio);
        MztErr e = {0, 0, NULL, NULL};
        unsigned char *d = NULL;
        size_t len = 0;
        int rc = mzt_read(c->sess, &io, &d, &len, &e);
        int answer = c->len > c->sent;
        mz_tls_ulk(c);
        /* What the engine answered (a key update, an alert) goes out now; if it cannot, the
         * next write says why. */
        if (answer) {
            int f = mz_tls_flush(c, &x, 0);
            if (f == 1) { mz_drop(x.err); x.err = MZ_UNIT; }
            if (f == 2) end = 2;
        }
        if (rc == 0) {
            /* kept for the next reader even when this one was cancelled while answering */
            mz_buf_add(n, (const char *)d, (int64_t)len);
            if (!end) { result = (int)len; end = 1; }
            mzt_bytes_free(d, len);
        } else if (end) {
            mz_drop(sio.err);
        } else if (sio.want) {
            x.events = POLLIN;
            int w = mz_tls_wait(&x);
            if (w == 1) *out = x.err;
            if (w) end = w;
        } else {
            *out = e.kind == 1 ? sio.err : mz_tls_stream_err(&e, &x);
            end = 1;
        }
        mz_tls_errfree(&e);
        mz_tls_lk(c);
    }
    c->reading = 0;
    mz_tls_ulk(c);
    if (end == 2) mz_tls_raise(&x);
    return result;
}
/* End a write: send, close the write half of the socket `half` (none when negative), then let
 * the next writer in. Until then `close()` leaves the socket alone. */
static int mz_tls_sent(MzTlsConn *c, MzTlsIo *x, int half) {
    int f = mz_tls_flush(c, x, 1);
    if (f != 2 && half >= 0) mz_sys_shutdown(half, SHUT_WR);
    mz_tls_lk(c);
    c->writing = 0;
    mz_tls_ulk(c);
    if (f == 2) mz_tls_raise(x);
    return f;
}
static int mz_tls_write(MzNet *n, const char *data, int64_t len, const char *site, V *out) {
    MzTlsConn *c = n->tls;
    if (!c) { *out = mz_net_closed(); return -1; }
    mz_tls_lk(c);
    if (c->writing || c->closing || !c->sess) {
        int busy = c->writing;
        mz_tls_ulk(c);
        *out = busy ? mz_tls_busy_err() : mz_net_closed();
        return -1;
    }
    c->writing = 1;
    MzPoll p = mz_poll_for(n);
    MzTlsIo x = {mz_fd(n), 0, &p, site, "write to a TLS stream", MZ_UNIT, NULL, 0, 0};
    MzTlsSio sio = {c, x.fd, 0, &p, MZ_UNIT};
    MztIo io = mz_tls_sio(&sio);
    MztErr e = {0, 0, NULL, NULL};
    if (mzt_write(c->sess, &io, data, (size_t)len, &e)) {
        c->writing = 0;
        mz_tls_ulk(c);
        *out = e.kind == 1 ? sio.err : mz_tls_stream_err(&e, &x);
        mz_tls_errfree(&e);
        return -1;
    }
    mz_tls_ulk(c);
    if (mz_tls_sent(c, &x, -1)) { *out = x.err; return -1; }
    return 0;
}
/* `shutdown()`: close_notify, then the write half of the socket. Nothing happens while another
 * task writes. */
static void mz_tls_shutdown(MzNet *n, const char *site) {
    MzTlsConn *c = n->tls;
    if (!c) return;
    mz_tls_lk(c);
    if (c->writing || c->closing || !c->sess) { mz_tls_ulk(c); return; }
    c->writing = 1;
    MzPoll p = mz_poll_for(n);
    MzTlsIo x = {mz_fd(n), 0, &p, site, "TLS close", MZ_UNIT, NULL, 0, 0};
    MzTlsSio sio = {c, x.fd, 0, &p, MZ_UNIT};
    MztIo io = mz_tls_sio(&sio);
    if (mzt_close(c->sess, &io) == 1) mz_drop(sio.err);
    mz_tls_ulk(c);
    if (mz_tls_sent(c, &x, x.fd)) mz_drop(x.err);
}
/* Close: nothing while a task reads or writes. A stream sends close_notify if the socket takes
 * it at once. */
static void mz_tls_free(MzNet *n) {
    if (!n->tls) return;
    if (n->kind == NK_TLSLISTEN) {
        mzt_server_free(n->tls);
        n->tls = NULL;
        return;
    }
    MzTlsConn *c = n->tls;
    mz_tls_lk(c);
    if (c->sess && !c->reading && !c->writing && !c->flushing) {
        MzPoll p = {-1, -1};
        MzTlsSio sio = {c, mz_fd(n), 0, &p, MZ_UNIT};
        MztIo io = mz_tls_sio(&sio);
        mzt_session_free(c->sess, &io);
        c->sess = NULL;
        while (c->sent < c->len) {
            ssize_t k = mz_sys_send(sio.fd, c->out + c->sent, c->len - c->sent, MSG_NOSIGNAL);
            if (k <= 0) break;
            c->sent += (size_t)k;
        }
        mz_gfree(c->out);
        c->out = NULL;
        c->sent = c->len = c->cap = 0;
    }
    mz_tls_ulk(c);
}
/* The stream's value is being freed, after `mz_tls_free`. */
static void mz_tls_destroy(MzNet *n) {
    if (n->kind != NK_TLS || !n->tls) return;
    MzTlsConn *c = n->tls;
#ifdef MZ_THREADS
    pthread_mutex_destroy(&c->lk);
#endif
    mz_gfree(c->out);
    mz_gfree(c);
    n->tls = NULL;
}
/* `close()` on a stream another task is using does nothing, as in the interpreter. */
static int mz_tls_close_blocked(MzNet *n) {
    if (n->kind != NK_TLS || !n->tls) return 0;
    MzTlsConn *c = n->tls;
    mz_tls_lk(c);
    int busy = c->reading || c->writing || c->flushing;
    /* decided under the lock: a task that comes now finds the stream closed, and does not use
     * the socket that is about to be closed, whose number another connection may get */
    if (!busy) c->closing = 1;
    mz_tls_ulk(c);
    return busy;
}
static V mz_tls_info(V r, int which) {
    MzNet *n = NET(r);
    MzTlsConn *c = n->kind == NK_TLS ? n->tls : NULL;
    char *s = NULL;
    int has = 0;
    if (c) {
        mz_tls_lk(c);
        has = c->sess ? mzt_info(c->sess, which, &s) : 0;
        mz_tls_ulk(c);
    }
    V v = mz_cstr(has && s ? s : "");
    if (has) mzt_str_free(s);
    if (which >= 2) return v;
    if (has) return mz_some(v);
    mz_drop(v);
    return mz_none();
}
BI(tls_alpn) { UNUSED; return mz_tls_info(r, 0); }
BI(tls_server_name) { UNUSED; return mz_tls_info(r, 1); }
BI(tls_version) { UNUSED; return mz_tls_info(r, 2); }
BI(tls_cipher_suite) { UNUSED; return mz_tls_info(r, 3); }
#else
/* Not linked: the code generator rejects the TLS built-ins (M1004), so these are never reached. */
static void mz_tls_free(MzNet *n) { (void)n; }
static void mz_tls_destroy(MzNet *n) { (void)n; }
static int mz_tls_fill(MzNet *n, MzPoll *p, const char *site, V *out) { (void)n; (void)p; (void)site; *out = mz_net_closed(); return -1; }
static int mz_tls_write(MzNet *n, const char *data, int64_t len, const char *site, V *out) { (void)n; (void)data; (void)len; (void)site; *out = mz_net_closed(); return -1; }
static void mz_tls_shutdown(MzNet *n, const char *site) { (void)n; (void)site; }
static int mz_tls_close_blocked(MzNet *n) { (void)n; return 0; }
#endif
#endif /* !__wasm__ */
