/* ---------- sockets ----------
 * What conc.c, net.c and tls.c call to reach the system's sockets: on Unix the calls of POSIX, on
 * Windows the same over Winsock, with its error code left in `errno`. A socket is an `int` there
 * too (a kernel handle has 32 significant bits), and where Unix uses a pipe, Windows has a pair
 * of connected sockets, which `WSAPoll` can wait for. */
#ifdef MZ_WIN
static BOOL CALLBACK mz_win_wsa(INIT_ONCE *once, void *a, void **b) {
    (void)once; (void)a; (void)b;
    WSADATA d;
    return WSAStartup(MAKEWORD(2, 2), &d) == 0;
}
static void mz_win_net_init(void) {
    static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
    InitOnceExecuteOnce(&once, mz_win_wsa, NULL, NULL);
}
/* 0 for 0, and -1 with the error in `errno` */
static int mz_win_sockres(int r) {
    if (r != SOCKET_ERROR) return r;
    errno = WSAGetLastError();
    return -1;
}
/* A child process does not get this process's sockets. */
static int mz_win_socket_made(SOCKET s) {
    if (s == INVALID_SOCKET) { errno = WSAGetLastError(); return -1; }
    SetHandleInformation((HANDLE)s, HANDLE_FLAG_INHERIT, 0);
    return (int)s;
}
static int mz_sys_socket(int family, int type, int protocol) {
    mz_win_net_init();
    return mz_win_socket_made(WSASocketW(family, type, protocol, NULL, 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT));
}
static int mz_sys_accept(int fd, struct sockaddr *a, int *n) { return mz_win_socket_made(accept((SOCKET)fd, a, n)); }
static int mz_sys_connect(int fd, const struct sockaddr *a, size_t n) { return mz_win_sockres(connect((SOCKET)fd, a, (int)n)); }
static int mz_sys_bind(int fd, const struct sockaddr *a, size_t n) { return mz_win_sockres(bind((SOCKET)fd, a, (int)n)); }
static int mz_sys_listen(int fd, int backlog) { return mz_win_sockres(listen((SOCKET)fd, backlog)); }
static int mz_win_len(size_t n) { return n > 0x40000000 ? 0x40000000 : (int)n; }
static ssize_t mz_sys_recv(int fd, void *p, size_t n, int flags) { return mz_win_sockres(recv((SOCKET)fd, p, mz_win_len(n), flags)); }
static ssize_t mz_sys_send(int fd, const void *p, size_t n, int flags) { return mz_win_sockres(send((SOCKET)fd, p, mz_win_len(n), flags)); }
/* A datagram longer than the buffer is cut, as on Unix. Windows also reports on the next receive
 * that an earlier datagram of this socket reached no socket; that is not an error of the receive. */
static ssize_t mz_sys_recvfrom(int fd, void *p, size_t n, int flags, struct sockaddr *a, int *an) {
    for (;;) {
        int room = an ? *an : 0;
        int r = recvfrom((SOCKET)fd, p, mz_win_len(n), flags, a, an);
        if (r != SOCKET_ERROR) return r;
        int e = WSAGetLastError();
        if (e == WSAEMSGSIZE) return mz_win_len(n);
        if (e == WSAECONNRESET) { if (an) *an = room; continue; }
        errno = e;
        return -1;
    }
}
static ssize_t mz_sys_sendto(int fd, const void *p, size_t n, int flags, const struct sockaddr *a, size_t an) {
    return mz_win_sockres(sendto((SOCKET)fd, p, mz_win_len(n), flags, a, (int)an));
}
static ssize_t mz_sys_read(int fd, void *p, size_t n) { return mz_sys_recv(fd, p, n, 0); }
static ssize_t mz_sys_write(int fd, const void *p, size_t n) { return mz_sys_send(fd, p, n, 0); }
static int mz_sys_close(int fd) { return mz_win_sockres(closesocket((SOCKET)fd)); }
static int mz_sys_shutdown(int fd, int how) { return mz_win_sockres(shutdown((SOCKET)fd, how)); }
static int mz_sys_getsockname(int fd, struct sockaddr *a, int *n) { return mz_win_sockres(getsockname((SOCKET)fd, a, n)); }
static int mz_sys_getpeername(int fd, struct sockaddr *a, int *n) { return mz_win_sockres(getpeername((SOCKET)fd, a, n)); }
static int mz_sys_setsockopt(int fd, int level, int name, const void *v, size_t n) { return mz_win_sockres(setsockopt((SOCKET)fd, level, name, v, (int)n)); }
static int mz_sys_getsockopt(int fd, int level, int name, void *v, int *n) { return mz_win_sockres(getsockopt((SOCKET)fd, level, name, v, n)); }
static void mz_set_nonblock(int fd, int on) {
    u_long v = (u_long)on;
    ioctlsocket((SOCKET)fd, FIONBIO, &v);
}
static void mz_set_noinherit(int fd) { SetHandleInformation((HANDLE)(SOCKET)fd, HANDLE_FLAG_INHERIT, 0); }
static int mz_sys_poll(struct pollfd *p, unsigned long n, int ms) { return mz_win_sockres(WSAPoll(p, n, ms)); }
/* Wait up to `ms` for a connect under way to end: 1 once it has (`SO_ERROR` says how), else 0.
 * `select` reports a failed connect on every version of Windows, which `WSAPoll` did not. */
static int mz_sys_wait_connect(int fd, int ms) {
    fd_set w, x;
    FD_ZERO(&w); FD_ZERO(&x);
    FD_SET((SOCKET)fd, &w); FD_SET((SOCKET)fd, &x);
    struct timeval tv = {ms / 1000, (ms % 1000) * 1000};
    int r = select(0, NULL, &w, &x, &tv);
    return r == SOCKET_ERROR ? 1 : r > 0;
}
/* Two connected sockets over the loopback interface, both blocking. The listener takes one
 * connection, and only the one made here: another process could connect first. */
static int mz_sys_socketpair(int *out) {
    struct sockaddr_in a, b, c;
    int an = sizeof a, bn = sizeof b, cn = sizeof c;
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    int l = mz_sys_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP), x = -1, y = -1;
    if (l < 0) return -1;
    BOOL one = 1;
    mz_sys_setsockopt(l, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, &one, sizeof one);
    if (mz_sys_bind(l, (struct sockaddr *)&a, sizeof a) || mz_sys_listen(l, 1) || mz_sys_getsockname(l, (struct sockaddr *)&a, &an)) goto fail;
    x = mz_sys_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (x < 0 || mz_sys_connect(x, (struct sockaddr *)&a, sizeof a) || mz_sys_getsockname(x, (struct sockaddr *)&b, &bn)) goto fail;
    for (;;) {
        cn = sizeof c;
        y = mz_sys_accept(l, (struct sockaddr *)&c, &cn);
        if (y < 0) goto fail;
        if (c.sin_port == b.sin_port && c.sin_addr.s_addr == b.sin_addr.s_addr) break;
        mz_sys_close(y);
    }
    mz_sys_close(l);
    mz_sys_setsockopt(x, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
    mz_sys_setsockopt(y, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
    out[0] = y;
    out[1] = x;
    return 0;
fail:;
    int e = errno;
    if (x >= 0) mz_sys_close(x);
    if (y >= 0) mz_sys_close(y);
    mz_sys_close(l);
    errno = e;
    return -1;
}
typedef unsigned long nfds_t;
#define mz_sys_pipe(p) mz_sys_socketpair(p)
/* The system's text for an error code, as Rust's `io::Error` shows it. */
static void mz_win_error_text(int code, char *out, int room) {
    wchar_t w[512];
    DWORD n = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, (DWORD)code, 0x0800, w, 512, NULL);
    while (n && (w[n - 1] == L' ' || w[n - 1] == L'\r' || w[n - 1] == L'\n' || w[n - 1] == L'\t')) n--;
    int k = n ? WideCharToMultiByte(CP_UTF8, 0, w, (int)n, out, room - 1, NULL, NULL) : 0;
    out[k] = 0;
}
#define mz_would_block(e) ((e) == WSAEWOULDBLOCK || (e) == EAGAIN)
#define mz_in_progress(e) ((e) == WSAEWOULDBLOCK || (e) == WSAEINPROGRESS)
#define MZ_ECONNREFUSED WSAECONNREFUSED
#define MZ_ETIMEDOUT WSAETIMEDOUT
#else /* Unix; elsewhere (WebAssembly) no code that is compiled calls these */
#define mz_sys_socket socket
#define mz_sys_accept accept
#define mz_sys_connect connect
#define mz_sys_bind bind
#define mz_sys_listen listen
#define mz_sys_recv recv
#define mz_sys_send send
#define mz_sys_recvfrom recvfrom
#define mz_sys_sendto sendto
#define mz_sys_read read
#define mz_sys_write write
#define mz_sys_close close
#define mz_sys_shutdown shutdown
#define mz_sys_getsockname getsockname
#define mz_sys_getpeername getpeername
#define mz_sys_setsockopt setsockopt
#define mz_sys_getsockopt getsockopt
#define mz_sys_poll poll
#define mz_sys_pipe pipe
#define mz_sys_socketpair(p) socketpair(AF_UNIX, SOCK_STREAM, 0, p)
#define mz_would_block(e) ((e) == EAGAIN || (e) == EWOULDBLOCK)
#define mz_in_progress(e) ((e) == EINPROGRESS)
#define MZ_ECONNREFUSED ECONNREFUSED
#define MZ_ETIMEDOUT ETIMEDOUT
#endif
