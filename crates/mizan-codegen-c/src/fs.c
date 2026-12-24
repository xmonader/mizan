/* ===== The file system: `Fs` and `FsRead` (docs/stdlib.md, "std.fs") =====
 * The same results and messages as mizan-eval's fsops.rs for the real file system. A capability
 * is CAP_FS / CAP_FSREAD (the whole file system) or CAP_FSAT + 2 * id + write, a root made by
 * `under` (paths relative to it; `..`, absolute paths and symlinks out are refused). `Fs.fake()`
 * is interpreter-only. Directory, write and metadata calls need POSIX: on wasm they are rejected
 * at compile time (M1206) and on other targets they return FsOther. */
#define CAP_FSAT 16
enum { MZ_SD_NOTFOUND, MZ_SD_DENIED, MZ_SD_EXISTS, MZ_SD_ESCAPES, MZ_SD_OTHER, MZ_SD_FILEINFO, MZ_SD_INSTANT, MZ_SD_TEMPDIR, MZ_SD_N };
static const MzDesc *mz_std_desc[MZ_SD_N];
/* Stand-ins for programs that use `sys.fs` without importing std.fs: they print the same, and
 * such a program cannot name the types to look inside. */
static const int mz_fid_none[3] = {-1, -1, -1};
static const char *const mz_fn_path[] = {"path", "message"};
static const char *const mz_fn_info[] = {"size", "is_dir", "modified"};
static const char *const mz_fn_instant[] = {"unix_millis"};
static const char *const mz_fn_tempdir[] = {"path", "fs"};
static const MzDesc mz_std_fallback[MZ_SD_N] = {
    {"FsNotFound", "FsError", -1, 1, mz_fid_none, mz_fn_path, NULL, NULL}, {"FsDenied", "FsError", -1, 1, mz_fid_none, mz_fn_path, NULL, NULL},
    {"FsExists", "FsError", -1, 1, mz_fid_none, mz_fn_path, NULL, NULL}, {"FsEscapes", "FsError", -1, 1, mz_fid_none, mz_fn_path, NULL, NULL},
    {"FsOther", "FsError", -1, 2, mz_fid_none, mz_fn_path, NULL, NULL}, {"FileInfo", NULL, -1, 3, mz_fid_none, mz_fn_info, NULL, NULL},
    {"Instant", NULL, -1, 1, mz_fid_none, mz_fn_instant, NULL, NULL}, {"TempDir", NULL, -1, 2, mz_fid_none, mz_fn_tempdir, NULL, NULL}};
static const MzDesc *mz_sdesc(int k) { return mz_std_desc[k] ? mz_std_desc[k] : &mz_std_fallback[k]; }
static V mz_fs_err(int k, const char *path, const char *msg) {
    V f[2]; f[0] = mz_cstr(path); int n = 1;
    if (k == MZ_SD_OTHER) { f[1] = mz_cstr(msg ? msg : ""); n = 2; }
    (void)n;
    return mz_err(mz_agg(T_VAR, mz_sdesc(k), f));
}
static V mz_fs_errno(const char *path, int e) {
    if (e == ENOENT) return mz_fs_err(MZ_SD_NOTFOUND, path, NULL);
    if (e == EACCES || e == EPERM) return mz_fs_err(MZ_SD_DENIED, path, NULL);
    if (e == EEXIST) return mz_fs_err(MZ_SD_EXISTS, path, NULL);
    char m[512]; snprintf(m, sizeof m, "%s (os error %d)", strerror(e), e);
    return mz_fs_err(MZ_SD_OTHER, path, m);
}
typedef struct { char *root; } MzFsRoot;
static MzFsRoot *mz_fs_roots;
static int64_t mz_fs_nroots, mz_fs_cap_roots;
#ifdef MZ_THREADS
static pthread_mutex_t mz_fs_lk = PTHREAD_MUTEX_INITIALIZER;
#endif
static int64_t mz_fs_add_root(char *root) {
#ifdef MZ_THREADS
    pthread_mutex_lock(&mz_fs_lk);
#endif
    if (mz_fs_nroots == mz_fs_cap_roots) {
        mz_fs_cap_roots = mz_fs_cap_roots ? 2 * mz_fs_cap_roots : 8;
        mz_fs_roots = realloc(mz_fs_roots, sizeof(MzFsRoot) * (size_t)mz_fs_cap_roots);
        if (!mz_fs_roots) abort();
    }
    mz_fs_roots[mz_fs_nroots].root = root;
    int64_t id = mz_fs_nroots++;
#ifdef MZ_THREADS
    pthread_mutex_unlock(&mz_fs_lk);
#endif
    return id;
}
static const char *mz_fs_root(int64_t id) {
#ifdef MZ_THREADS
    pthread_mutex_lock(&mz_fs_lk);
#endif
    const char *r = mz_fs_roots[id].root;
#ifdef MZ_THREADS
    pthread_mutex_unlock(&mz_fs_lk);
#endif
    return r;
}
/* Is `r` a file-system capability? Sets whether it may write and its root (NULL: whole). */
static int mz_fs_is(V r, int *write, const char **root) {
    if (r.t != T_CAP) return 0;
    if (r.u.i == CAP_FS || r.u.i == CAP_FSREAD) { *write = r.u.i == CAP_FS; *root = NULL; return 1; }
    if (r.u.i >= CAP_FSAT) { *write = (int)((r.u.i - CAP_FSAT) & 1); *root = mz_fs_root((r.u.i - CAP_FSAT) / 2); return 1; }
    return 0;
}
static char *mz_cdup(const char *s) { size_t n = strlen(s); char *p = mz_alloc(n + 1); memcpy(p, s, n + 1); return p; }
static const char *mz_vstr(V v) { return v.t == T_STR ? STR(v)->s : ""; }
/* `a` joined with `b` like Rust's Path::join for a relative `b`. */
static char *mz_path_join(const char *a, const char *b) {
    size_t n = strlen(a), m = strlen(b);
    if (!m) return mz_cdup(a);
    if (b[0] == '/' || !n) return mz_cdup(b);
    char *p = mz_alloc(n + m + 2);
    memcpy(p, a, n);
    size_t k = n;
    if (a[n - 1] != '/') p[k++] = '/';
    memcpy(p + k, b, m + 1);
    return p;
}
#if (defined(__unix__) || defined(__APPLE__)) && !defined(__wasm__)
#define MZ_POSIX_FS 1
#include <dirent.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <fcntl.h>
#include <unistd.h>
#include <limits.h>
/* XSI, hidden by _POSIX_C_SOURCE alone in some C libraries */
char *realpath(const char *restrict path, char *restrict resolved);
#endif
/* Rust's Path::starts_with: whole components. */
static int mz_path_under(const char *p, const char *root) {
    size_t n = strlen(root);
    if (strncmp(p, root, n)) return 0;
    return p[n] == 0 || p[n] == '/' || (n > 0 && root[n - 1] == '/');
}
static int mz_path_pop(char *p) {
    size_t n = strlen(p);
    while (n > 1 && p[n - 1] == '/') p[--n] = 0;
    char *s = strrchr(p, '/');
    if (!s) { if (!*p) return 0; p[0] = 0; return 1; }
    if (s == p) { if (!p[1]) return 0; p[1] = 0; return 1; }
    *s = 0;
    return 1;
}
/* The real path a program's path names under `root` (NULL: as given), or an error value. */
static int mz_fs_target(const char *root, const char *p, char **out, V *e) {
    if (!root) { *out = mz_cdup(p); return 0; }
    if (p[0] == '/') { *e = mz_fs_err(MZ_SD_ESCAPES, p, NULL); return -1; }
    MzSB rel; sb_init(&rel);
    const char *s = p;
    while (*s) {
        const char *t = strchr(s, '/');
        size_t k = t ? (size_t)(t - s) : strlen(s);
        if (k == 2 && s[0] == '.' && s[1] == '.') { free(rel.p); *e = mz_fs_err(MZ_SD_ESCAPES, p, NULL); return -1; }
        if (k && !(k == 1 && s[0] == '.')) { if (rel.n) sb_ch(&rel, '/'); sb_put(&rel, s, k); }
        s += k;
        if (*s == '/') s++;
    }
    char *r = sb_cstr(&rel);
    char *full = mz_path_join(root, r);
    free(rel.p);
#ifdef MZ_POSIX_FS
    char *probe = mz_cdup(full);
    for (;;) {
        struct stat st;
        if (lstat(probe, &st) == 0) {
            char *cp = realpath(probe, NULL);
            int ok = cp && mz_path_under(cp, root);
            free(cp);
            if (!ok) { free(probe); free(full); *e = mz_fs_err(MZ_SD_ESCAPES, p, NULL); return -1; }
            break;
        }
        if (!mz_path_pop(probe)) break;
    }
    free(probe);
#endif
    *out = full;
    return 0;
}
#define FS_ARGS int write; const char *root; if (!mz_fs_is(r, &write, &root)) mz_nomethod(__func__ + 5, r, site); (void)write
#define FS_TARGET(var, pathv, onerr) char *var; { V e_; if (mz_fs_target(root, mz_vstr(pathv), &var, &e_) < 0) { onerr; return e_; } }

static int mz_read_all(const char *path, MzSB *b, int *err) {
    FILE *f = fopen(path, "rb");
    if (!f) { *err = errno; return -1; }
    sb_init(b);
    char buf[65536]; size_t k;
    while ((k = fread(buf, 1, sizeof buf, f)) > 0) sb_put(b, buf, k);
    if (ferror(f)) { *err = errno; fclose(f); free(b->p); return -1; }
    fclose(f);
    return 0;
}
static V mz_fs_read_text_at(V r, V a0, const char *site) {
    int write; const char *root;
    if (!mz_fs_is(r, &write, &root)) mz_nomethod("read_text", r, site);
    const char *p = mz_vstr(a0);
    char msg[1024];
    char *full; V e;
    if (mz_fs_target(root, p, &full, &e) < 0) { mz_drop(e); snprintf(msg, sizeof msg, "%s: path escapes the root", p); return mz_err(mz_io_error(msg)); }
    MzSB b; int er;
    if (mz_read_all(full, &b, &er) < 0) { free(full); snprintf(msg, sizeof msg, "%s: %s (os error %d)", p, strerror(er), er); return mz_err(mz_io_error(msg)); }
    free(full);
    if (!mz_utf8_valid((const unsigned char *)b.p, (int64_t)b.n)) { free(b.p); snprintf(msg, sizeof msg, "%s: stream did not contain valid UTF-8", p); return mz_err(mz_io_error(msg)); }
    return mz_ok(sb_done(&b));
}
BI(fs_read_text) { UNUSED; return mz_fs_read_text_at(r, a0, site); }
BI(fs_read_bytes) {
    UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0);
    MzSB b; int er;
    if (mz_read_all(full, &b, &er) < 0) { free(full); return mz_fs_errno(mz_vstr(a0), er); }
    free(full);
    V v = mz_bytes_v((const uint8_t *)b.p, (int64_t)b.n);
    free(b.p);
    return mz_ok(v);
}
BI(fs_read_lines) {
    UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0);
    MzSB b; int er;
    if (mz_read_all(full, &b, &er) < 0) { free(full); return mz_fs_errno(mz_vstr(a0), er); }
    free(full);
    if (!mz_utf8_valid((const unsigned char *)b.p, (int64_t)b.n)) { free(b.p); return mz_fs_err(MZ_SD_OTHER, mz_vstr(a0), "stream did not contain valid UTF-8"); }
    V s = sb_done(&b);
    V l = mz_b_lines(s, MZ_UNIT, MZ_UNIT, site);
    mz_drop(s);
    return mz_ok(l);
}
static V mz_fs_under_v(const char *root, const char *p, int write, const char *site) {
    char *full; V e;
    if (mz_fs_target(root, p, &full, &e) < 0) { mz_drop(e); mz_panicf(site, "`under(%s)` escapes the root", p); }
    char *abs = NULL;
#ifdef MZ_POSIX_FS
    abs = realpath(full, NULL);
    if (!abs) {
        char cwd[4096];
        if (full[0] != '/' && getcwd(cwd, sizeof cwd)) abs = mz_path_join(cwd, full);
        else abs = mz_cdup(full);
    }
#else
    abs = mz_cdup(full);
#endif
    free(full);
    return mz_cap(CAP_FSAT + 2 * mz_fs_add_root(abs) + (write ? 1 : 0));
}
BI(fs_under) { UNUSED; FS_ARGS; return mz_fs_under_v(root, mz_vstr(a0), write, site); }

#ifdef MZ_POSIX_FS
BI(fs_exists) {
    UNUSED; FS_ARGS;
    char *full; V e;
    if (mz_fs_target(root, mz_vstr(a0), &full, &e) < 0) { mz_drop(e); return mz_bool(0); }
    struct stat st;
    int ok = stat(full, &st) == 0;
    free(full);
    return mz_bool(ok);
}
static int mz_cmp_cstr(const void *a, const void *b) { return strcmp(*(char *const *)a, *(char *const *)b); }
/* Sorted entry names of a directory (without . and ..), or NULL with errno set. */
static char **mz_dir_names(const char *path, int64_t *cnt) {
    DIR *d = opendir(path);
    if (!d) return NULL;
    int64_t n = 0, cap = 16;
    char **a = mz_alloc(sizeof(char *) * (size_t)cap);
    struct dirent *de;
    while ((de = readdir(d))) {
        if (!strcmp(de->d_name, ".") || !strcmp(de->d_name, "..")) continue;
        if (n == cap) { cap *= 2; a = realloc(a, sizeof(char *) * (size_t)cap); if (!a) abort(); }
        a[n++] = mz_cdup(de->d_name);
    }
    closedir(d);
    qsort(a, (size_t)n, sizeof(char *), mz_cmp_cstr);
    *cnt = n;
    return a;
}
static void mz_names_free(char **a, int64_t n) { for (int64_t i = 0; i < n; i++) free(a[i]); free(a); }
BI(fs_list_dir) {
    UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0);
    int64_t n; char **a = mz_dir_names(full, &n);
    int er = errno;
    free(full);
    if (!a) return mz_fs_errno(mz_vstr(a0), er);
    MzVec *o = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) mz_vec_push(o, mz_cstr(a[i]));
    mz_names_free(a, n);
    return mz_ok(mz_obj(T_LIST, o));
}
static char *mz_under_dir(const char *dir, const char *name) {
    if (!*dir || !strcmp(dir, ".")) return mz_cdup(name);
    return mz_path_join(dir, name);
}
static int mz_walk(const char *dir, const char *shown, MzVec *o) {
    int64_t n; char **a = mz_dir_names(dir, &n);
    if (!a) return errno;
    int rc = 0;
    for (int64_t i = 0; i < n && !rc; i++) {
        char *child = mz_path_join(dir, a[i]);
        char *s = mz_under_dir(shown, a[i]);
        mz_vec_push(o, mz_cstr(s));
        struct stat st;
        if (lstat(child, &st) == 0 && S_ISDIR(st.st_mode)) rc = mz_walk(child, s, o);
        free(child); free(s);
    }
    mz_names_free(a, n);
    return rc;
}
BI(fs_walk) {
    UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0);
    MzVec *o = mz_vec_new(0);
    int er = mz_walk(full, mz_vstr(a0), o);
    free(full);
    V l = mz_obj(T_LIST, o);
    if (er) { mz_drop(l); return mz_fs_errno(mz_vstr(a0), er); }
    return mz_ok(l);
}
static V mz_file_info(int64_t size, int is_dir, int64_t ms) {
    V t = mz_int(ms);
    V f[3] = {mz_int(size), mz_bool(is_dir), mz_agg(T_REC, mz_sdesc(MZ_SD_INSTANT), &t)};
    return mz_agg(T_REC, mz_sdesc(MZ_SD_FILEINFO), f);
}
BI(fs_metadata) {
    UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0);
    struct stat st;
    int ok = stat(full, &st) == 0, er = errno;
    free(full);
    if (!ok) return mz_fs_errno(mz_vstr(a0), er);
#ifdef __APPLE__
    int64_t ms = (int64_t)st.st_mtimespec.tv_sec * 1000 + st.st_mtimespec.tv_nsec / 1000000;
#else
    int64_t ms = (int64_t)st.st_mtim.tv_sec * 1000 + st.st_mtim.tv_nsec / 1000000;
#endif
    return mz_ok(mz_file_info((int64_t)st.st_size, S_ISDIR(st.st_mode), ms));
}
static int mz_write_file(const char *path, const char *mode, const char *d, size_t n) {
    FILE *f = fopen(path, mode);
    if (!f) return errno;
    if (n && fwrite(d, 1, n, f) != n) { int e = errno; fclose(f); return e; }
    if (fclose(f) != 0) return errno;
    return 0;
}
static V mz_fs_write(V r, V a0, V a1, const char *mode, int bytes, const char *site) {
    FS_ARGS; FS_TARGET(full, a0, (void)0);
    int64_t n = 0; char *d;
    if (bytes) d = (char *)mz_bytes_raw(a1, &n); else { n = a1.t == T_STR ? STR(a1)->len : 0; d = mz_alloc((size_t)(n + 1)); if (n) memcpy(d, STR(a1)->s, (size_t)n); }
    int er = mz_write_file(full, mode, d, (size_t)n);
    free(d); free(full);
    return er ? mz_fs_errno(mz_vstr(a0), er) : mz_ok(MZ_UNIT);
}
BI(fs_write_text) { return mz_fs_write(r, a0, a1, "wb", 0, site); }
BI(fs_append_text) { return mz_fs_write(r, a0, a1, "ab", 0, site); }
BI(fs_write_bytes) { return mz_fs_write(r, a0, a1, "wb", 1, site); }
BI(fs_append_bytes) { return mz_fs_write(r, a0, a1, "ab", 1, site); }
static V mz_fs_unit(int rc, int er, V a0) { return rc == 0 ? mz_ok(MZ_UNIT) : mz_fs_errno(mz_vstr(a0), er); }
BI(fs_create_dir) { UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0); int rc = mkdir(full, 0777), er = errno; free(full); return mz_fs_unit(rc, er, a0); }
static int mz_isdir(const char *p) { struct stat st; return stat(p, &st) == 0 && S_ISDIR(st.st_mode); }
/* Rust's create_dir_all. */
static int mz_mkdir_all(char *p) {
    size_t n = strlen(p);
    while (n > 1 && p[n - 1] == '/') p[--n] = 0;
    if (!*p) return 0;
    if (mkdir(p, 0777) == 0) return 0;
    if (errno != ENOENT) return mz_isdir(p) ? 0 : errno;
    char *par = mz_cdup(p);
    int rc = 0;
    if (mz_path_pop(par)) rc = mz_mkdir_all(par);
    free(par);
    if (rc) return rc;
    if (mkdir(p, 0777) == 0) return 0;
    return mz_isdir(p) ? 0 : errno;
}
BI(fs_create_dir_all) { UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0); int er = mz_mkdir_all(full); free(full); return mz_fs_unit(er ? -1 : 0, er, a0); }
BI(fs_remove_file) { UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0); int rc = unlink(full), er = errno; free(full); return mz_fs_unit(rc, er, a0); }
BI(fs_remove_dir) { UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0); int rc = rmdir(full), er = errno; free(full); return mz_fs_unit(rc, er, a0); }
static int mz_rm_all(const char *p) {
    struct stat st;
    if (lstat(p, &st) != 0) return errno;
    if (!S_ISDIR(st.st_mode)) return unlink(p) == 0 ? 0 : errno;
    int64_t n; char **a = mz_dir_names(p, &n);
    if (!a) return errno;
    int rc = 0;
    for (int64_t i = 0; i < n && !rc; i++) { char *c = mz_path_join(p, a[i]); rc = mz_rm_all(c); free(c); }
    mz_names_free(a, n);
    if (rc) return rc;
    return rmdir(p) == 0 ? 0 : errno;
}
BI(fs_remove_all) { UNUSED; FS_ARGS; FS_TARGET(full, a0, (void)0); int er = mz_rm_all(full); free(full); return mz_fs_unit(er ? -1 : 0, er, a0); }
BI(fs_rename) {
    UNUSED; FS_ARGS; FS_TARGET(from, a0, (void)0); FS_TARGET(to, a1, free(from));
    int rc = rename(from, to), er = errno;
    free(from); free(to);
    return mz_fs_unit(rc, er, a0);
}
BI(fs_copy) {
    UNUSED; FS_ARGS; FS_TARGET(from, a0, (void)0); FS_TARGET(to, a1, free(from));
    MzSB b; int er;
    if (mz_read_all(from, &b, &er) < 0) { free(from); free(to); return mz_fs_errno(mz_vstr(a0), er); }
    er = mz_write_file(to, "wb", b.p, b.n);
    free(b.p); free(from); free(to);
    return er ? mz_fs_errno(mz_vstr(a1), er) : mz_ok(MZ_UNIT);
}
static void mz_os_random(uint8_t *p, size_t n) {
    FILE *f = fopen("/dev/urandom", "rb");
    size_t got = f ? fread(p, 1, n, f) : 0;
    if (f) fclose(f);
    if (got != n) { fflush(stdout); fputs("panic: cannot read the operating system's random numbers (/dev/urandom)\n", stderr); exit(1); }
}
static V mz_fs_temp(V r, V a0, int dir, const char *site) {
    FS_ARGS;
    const char *prefix = mz_vstr(a0);
    if (strchr(prefix, '/') || !strcmp(prefix, ".") || !strcmp(prefix, ".."))
        return mz_fs_err(MZ_SD_OTHER, prefix, "a temporary name prefix cannot contain `/`");
    static const char alpha[] = "abcdefghijklmnopqrstuvwxyz0123456789";
    for (int tries = 0; tries < 16; tries++) {
        uint8_t rb[10]; mz_os_random(rb, sizeof rb);
        MzSB nb; sb_init(&nb); sb_puts(&nb, prefix);
        for (int i = 0; i < 10; i++) sb_ch(&nb, alpha[rb[i] % 36]);
        char *name = sb_cstr(&nb);
        char *shown, *full;
        if (root) {
            shown = mz_cdup(name);
            V e;
            if (mz_fs_target(root, name, &full, &e) < 0) { free(nb.p); free(shown); return e; }
        } else {
            const char *tmp = getenv("TMPDIR");
            shown = mz_path_join(tmp && *tmp ? tmp : "/tmp", name);
            full = mz_cdup(shown);
        }
        free(nb.p);
        int rc;
        if (dir) rc = mkdir(full, 0777);
        else { int fd = open(full, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0666); rc = fd < 0 ? -1 : 0; if (fd >= 0) close(fd); }
        int er = errno;
        free(full);
        if (rc != 0 && er == EEXIST) { free(shown); continue; }
        if (rc != 0) { V e = mz_fs_errno(shown, er); free(shown); return e; }
        V pv = mz_cstr(shown);
        if (!dir) { free(shown); return mz_ok(pv); }
        V f[2] = {pv, mz_fs_under_v(root, shown, 1, site)};
        free(shown);
        return mz_ok(mz_agg(T_REC, mz_sdesc(MZ_SD_TEMPDIR), f));
    }
    return mz_fs_err(MZ_SD_EXISTS, prefix, NULL);
}
BI(fs_temp_dir) { UNUSED; return mz_fs_temp(r, a0, 1, site); }
BI(fs_temp_file) { UNUSED; return mz_fs_temp(r, a0, 0, site); }
#else
static V mz_fs_unsup(V a0) { return mz_fs_err(MZ_SD_OTHER, mz_vstr(a0), "not supported on this platform"); }
BI(fs_exists) { UNUSED; return mz_bool(0); }
BI(fs_list_dir) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_walk) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_metadata) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_write_text) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_append_text) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_write_bytes) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_append_bytes) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_create_dir) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_create_dir_all) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_remove_file) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_remove_dir) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_remove_all) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_rename) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_copy) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_temp_dir) { UNUSED; return mz_fs_unsup(a0); }
BI(fs_temp_file) { UNUSED; return mz_fs_unsup(a0); }
#endif

/* ----- glob: `*`, `?`, `[...]` within a component, `**` across components ----- */
static uint32_t *mz_cps(const char *s, int64_t n, int64_t *cnt) {
    uint32_t *o = mz_alloc(sizeof(uint32_t) * (size_t)(n + 1));
    int64_t i = 0, k = 0;
    while (i < n) o[k++] = mz_u8_next(s, n, &i);
    *cnt = k;
    return o;
}
/* (matched, length) of the pattern element at `p` against `c`. */
static int64_t mz_glob_elem(const uint32_t *p, int64_t pn, uint32_t c, int *hit) {
    if (p[0] == '?') { *hit = 1; return 1; }
    if (p[0] == '[') {
        int64_t i = 1;
        int neg = i < pn && (p[i] == '!' || p[i] == '^');
        if (neg) i++;
        int64_t start = i; int h = 0;
        while (i < pn && (p[i] != ']' || i == start)) {
            if (i + 2 < pn && p[i + 1] == '-' && p[i + 2] != ']') { if (p[i] <= c && c <= p[i + 2]) h = 1; i += 3; }
            else { if (p[i] == c) h = 1; i++; }
        }
        if (i >= pn) { *hit = c == '['; return 1; }
        *hit = h != neg;
        return i + 1;
    }
    *hit = p[0] == c;
    return 1;
}
static int mz_glob_comp(const uint32_t *pat, int64_t pn, const uint32_t *name, int64_t nn) {
    int64_t p = 0, n = 0, sp = -1, sn = 0;
    while (n < nn) {
        if (p < pn && pat[p] == '*') { sp = p; sn = n; p++; continue; }
        if (p < pn) { int hit; int64_t len = mz_glob_elem(pat + p, pn - p, name[n], &hit); if (hit) { p += len; n++; continue; } }
        if (sp >= 0) { p = sp + 1; sn++; n = sn; continue; }
        return 0;
    }
    while (p < pn && pat[p] == '*') p++;
    return p == pn;
}
typedef struct { const char *s; int64_t n; } MzSl;
static int64_t mz_split_comps(const char *s, MzSl *out, int64_t max) {
    int64_t k = 0;
    while (*s) {
        const char *t = strchr(s, '/');
        int64_t n = t ? t - s : (int64_t)strlen(s);
        if (n && !(n == 1 && s[0] == '.') && k < max) { out[k].s = s; out[k].n = n; k++; }
        s += n;
        if (*s == '/') s++;
    }
    return k;
}
static int mz_glob_match(const MzSl *pat, int64_t pn, const MzSl *path, int64_t qn) {
    if (!pn) return qn == 0;
    if (pat[0].n == 2 && pat[0].s[0] == '*' && pat[0].s[1] == '*') {
        for (int64_t k = 0; k <= qn; k++) if (mz_glob_match(pat + 1, pn - 1, path + k, qn - k)) return 1;
        return 0;
    }
    if (!qn) return 0;
    int64_t a, b;
    uint32_t *pc = mz_cps(pat[0].s, pat[0].n, &a), *nc = mz_cps(path[0].s, path[0].n, &b);
    int ok = mz_glob_comp(pc, a, nc, b);
    free(pc); free(nc);
    return ok && mz_glob_match(pat + 1, pn - 1, path + 1, qn - 1);
}
static int mz_has_magic(MzSl c) { for (int64_t i = 0; i < c.n; i++) if (c.s[i] == '*' || c.s[i] == '?' || c.s[i] == '[') return 1; return 0; }
BI(fs_glob) {
    UNUSED; FS_ARGS;
    const char *pat = mz_vstr(a0);
    int64_t plen = (int64_t)strlen(pat);
    MzSl *parts = mz_alloc(sizeof(MzSl) * (size_t)(plen + 1));
    int64_t np = mz_split_comps(pat, parts, plen + 1), lit = 0;
    while (lit < np && !mz_has_magic(parts[lit])) lit++;
    if (lit == np) {
        free(parts);
        V ex = mz_b_fs_exists(r, a0, MZ_UNIT, site);
        MzVec *o = mz_vec_new(1);
        if (mz_truth(ex) && np > 0) mz_vec_push(o, mz_dup(a0));
        return mz_ok(mz_obj(T_LIST, o));
    }
    MzSB b; sb_init(&b);
    if (pat[0] == '/') sb_ch(&b, '/');
    for (int64_t i = 0; i < lit; i++) { if (i) sb_ch(&b, '/'); sb_put(&b, parts[i].s, (size_t)parts[i].n); }
    if (!b.n && !root) sb_ch(&b, '.');
    V base = sb_done(&b);
    V listed = mz_b_fs_walk(r, base, MZ_UNIT, site);
    mz_drop(base);
    if (!(listed.t == T_VAR && AGG(listed)->d == &MZ_D_OK)) {
        V inner = AGG(listed)->f[0];
        if (inner.t == T_VAR && AGG(inner)->d == mz_sdesc(MZ_SD_NOTFOUND)) { mz_drop(listed); free(parts); return mz_ok(mz_list_empty()); }
        free(parts);
        return listed;
    }
    MzVec *all = VEC(AGG(listed)->f[0]), *o = mz_vec_new(0);
    for (int64_t i = 0; i < all->len; i++) {
        V x = all->a[i];
        MzSl *cs = mz_alloc(sizeof(MzSl) * (size_t)(STR(x)->len + 1));
        int64_t nc = mz_split_comps(STR(x)->s, cs, STR(x)->len + 1);
        if (nc >= lit && mz_glob_match(parts + lit, np - lit, cs + lit, nc - lit)) mz_vec_push(o, mz_dup(x));
        free(cs);
    }
    mz_drop(listed);
    free(parts);
    return mz_ok(mz_obj(T_LIST, o));
}
