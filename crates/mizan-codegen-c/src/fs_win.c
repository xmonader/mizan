/* ---------- files on Windows ----------
 * The calls of POSIX that os.c and file.c make, over the `W` functions, with paths in UTF-8. A
 * file descriptor is the handle (32 significant bits), or 0, 1 or 2 for the standard ones. A
 * failed call leaves the error of Windows in `errno`, above `MZ_W32`, so that it cannot be taken
 * for one of the C library. The macros take arguments, so that fields named `read` or `write` and
 * `struct stat` are left as they are. */
#ifdef MZ_WIN
#include <fcntl.h>
#include <sys/stat.h>
#include <winioctl.h>
#define MZ_W32 100000
#ifndef O_CLOEXEC
#define O_CLOEXEC 0 /* no handle is made inheritable */
#endif
#ifndef O_NONBLOCK
#define O_NONBLOCK 0
#endif
#ifndef O_NOCTTY
#define O_NOCTTY 0
#endif
#ifndef S_IFLNK
#define S_IFLNK 0xA000
#endif
#define S_ISLNK(m) (((m) & S_IFMT) == S_IFLNK)
#define LOCK_SH 1
#define LOCK_EX 2
#define LOCK_NB 4
#define LOCK_UN 8

/* MinGW's `struct stat` has a 32-bit size. */
struct mz_w_stat { unsigned short st_mode; int64_t st_size; };

static int mz_w_fail(DWORD code) { errno = MZ_W32 + (int)code; return -1; }
static int mz_w_last(void) { return mz_w_fail(GetLastError()); }
static wchar_t *mz_win_wide(const char *s, size_t n) {
    int k = n ? MultiByteToWideChar(CP_UTF8, 0, s, (int)n, NULL, 0) : 0;
    wchar_t *w = mz_galloc(((size_t)k + 1) * sizeof *w);
    if (k) MultiByteToWideChar(CP_UTF8, 0, s, (int)n, w, k);
    w[k] = 0;
    return w;
}
/* The path `p` for the `W` functions. From about 260 characters on they take only the `\\?\`
 * form of a full path, which Rust's standard library writes by itself; so does this. `always`
 * for a path that names will be added to. */
static wchar_t *mz_w_path(const char *p, int always) {
    wchar_t *w = mz_win_wide(p, strlen(p));
    DWORD n = GetFullPathNameW(w, 0, NULL, NULL); /* with the NUL */
    if (!n || (!always && n < 240) || !wcsncmp(w, L"\\\\?\\", 4)) return w;
    wchar_t *full = mz_galloc(((size_t)n + 8) * sizeof *full);
    /* room before the path for `\\?\UNC\`, which takes the place of the two of a share */
    DWORD got = GetFullPathNameW(w, n, full + 6, NULL);
    if (!got || got >= n || !wcsncmp(full + 6, L"\\\\.\\", 4)) { free(full); return w; }
    free(w);
    if (!wcsncmp(full + 6, L"\\\\", 2)) {
        memcpy(full, L"\\\\?\\UNC", 7 * sizeof *full);
    } else {
        memcpy(full + 2, L"\\\\?\\", 4 * sizeof *full);
        memmove(full, full + 2, ((size_t)got + 5) * sizeof *full);
    }
    return full;
}
/* `w` as UTF-8, a lone surrogate as U+FFFD (Rust's `to_string_lossy`). */
static char *mz_w_utf8(const wchar_t *w) {
    int k = WideCharToMultiByte(CP_UTF8, 0, w, -1, NULL, 0, NULL, NULL);
    char *s = mz_galloc((size_t)k + 1);
    WideCharToMultiByte(CP_UTF8, 0, w, -1, s, k, NULL, NULL);
    s[k] = 0;
    return s;
}
static HANDLE mz_w_handle(int fd) {
    if (fd == 0) return GetStdHandle(STD_INPUT_HANDLE);
    if (fd == 1 || fd == 2) return GetStdHandle(fd == 1 ? STD_OUTPUT_HANDLE : STD_ERROR_HANDLE);
    return (HANDLE)(intptr_t)fd;
}
/* A handle on `p`, a directory included; `flags` may ask for the link itself. */
static HANDLE mz_w_create(const char *p, DWORD access, DWORD how, DWORD flags) {
    wchar_t *w = mz_w_path(p, 0);
    HANDLE h = CreateFileW(w, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, how, flags, NULL);
    DWORD e = GetLastError();
    free(w);
    SetLastError(e);
    return h;
}
static int mz_w_open(const char *p, int flags, int mode) {
    (void)mode;
    int how = flags & (O_RDONLY | O_WRONLY | O_RDWR);
    DWORD access = how == O_RDWR ? GENERIC_READ | GENERIC_WRITE : how == O_WRONLY ? GENERIC_WRITE : GENERIC_READ;
    if (flags & O_APPEND) access = FILE_GENERIC_WRITE & ~(DWORD)FILE_WRITE_DATA;
    DWORD disposition = flags & O_EXCL ? CREATE_NEW : flags & O_CREAT ? OPEN_ALWAYS : OPEN_EXISTING;
    HANDLE h = mz_w_create(p, access, disposition, FILE_ATTRIBUTE_NORMAL);
    if (h == INVALID_HANDLE_VALUE) return mz_w_last();
    if ((flags & O_TRUNC) && !SetEndOfFile(h)) {
        DWORD e = GetLastError();
        CloseHandle(h);
        return mz_w_fail(e);
    }
    return (int)(intptr_t)h;
}
static int mz_w_close(int fd) { return CloseHandle(mz_w_handle(fd)) ? 0 : mz_w_last(); }
static DWORD mz_w_len(size_t n) { return n > 0x40000000 ? 0x40000000 : (DWORD)n; }
static ssize_t mz_w_transfer(int fd, void *p, size_t n, const int64_t *at, int writing) {
    OVERLAPPED o;
    memset(&o, 0, sizeof o);
    if (at) {
        o.Offset = (DWORD)*at;
        o.OffsetHigh = (DWORD)(*at >> 32);
    }
    DWORD got = 0;
    BOOL ok = writing ? WriteFile(mz_w_handle(fd), p, mz_w_len(n), &got, at ? &o : NULL)
                      : ReadFile(mz_w_handle(fd), p, mz_w_len(n), &got, at ? &o : NULL);
    if (ok) return (ssize_t)got;
    DWORD e = GetLastError();
    /* the end of a file read at a position, and of a pipe nobody writes to any more */
    if (!writing && (e == ERROR_HANDLE_EOF || e == ERROR_BROKEN_PIPE)) return 0;
    return mz_w_fail(e);
}
static ssize_t mz_w_read(int fd, void *p, size_t n) { return mz_w_transfer(fd, p, n, NULL, 0); }
static ssize_t mz_w_write(int fd, const void *p, size_t n) { return mz_w_transfer(fd, (void *)p, n, NULL, 1); }
static ssize_t mz_w_pread(int fd, void *p, size_t n, int64_t at) { return mz_w_transfer(fd, p, n, &at, 0); }
static ssize_t mz_w_pwrite(int fd, const void *p, size_t n, int64_t at) { return mz_w_transfer(fd, (void *)p, n, &at, 1); }
static int mz_w_ftruncate(int fd, int64_t n) {
    FILE_END_OF_FILE_INFO i;
    i.EndOfFile.QuadPart = n;
    return SetFileInformationByHandle(mz_w_handle(fd), FileEndOfFileInfo, &i, sizeof i) ? 0 : mz_w_last();
}
static int mz_w_fsync(int fd) { return FlushFileBuffers(mz_w_handle(fd)) ? 0 : mz_w_last(); }
/* The whole file, as the interpreter's `File::lock` does it. */
static int mz_w_flock(int fd, int how) {
    OVERLAPPED o;
    memset(&o, 0, sizeof o);
    if (how & LOCK_UN) return UnlockFileEx(mz_w_handle(fd), 0, MAXDWORD, MAXDWORD, &o) ? 0 : mz_w_last();
    DWORD flags = (how & LOCK_EX ? LOCKFILE_EXCLUSIVE_LOCK : 0) | (how & LOCK_NB ? LOCKFILE_FAIL_IMMEDIATELY : 0);
    if (LockFileEx(mz_w_handle(fd), flags, 0, MAXDWORD, MAXDWORD, &o)) return 0;
    if (GetLastError() == ERROR_LOCK_VIOLATION || GetLastError() == ERROR_IO_PENDING) { errno = EWOULDBLOCK; return -1; }
    return mz_w_last();
}
/* A symbolic link or a junction: a reparse point that stands for another name. */
static int mz_w_is_link(HANDLE h) {
    FILE_ATTRIBUTE_TAG_INFO t;
    return GetFileInformationByHandleEx(h, FileAttributeTagInfo, &t, sizeof t) && (t.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) && IsReparseTagNameSurrogate(t.ReparseTag);
}
static int mz_w_stat_handle(HANDLE h, struct mz_w_stat *st, int link) {
    memset(st, 0, sizeof *st);
    DWORD type = GetFileType(h);
    if (type != FILE_TYPE_DISK) {
        st->st_mode = type == FILE_TYPE_PIPE ? S_IFIFO : S_IFCHR;
        return 0;
    }
    BY_HANDLE_FILE_INFORMATION i;
    if (!GetFileInformationByHandle(h, &i)) return mz_w_last();
    int dir = (i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
    /* a mode says no more than whether the file is read-only, as in the interpreter */
    int mode = i.dwFileAttributes & FILE_ATTRIBUTE_READONLY ? 0444 : 0644;
    st->st_mode = (unsigned short)((link && mz_w_is_link(h) ? S_IFLNK : dir ? S_IFDIR : S_IFREG) | mode);
    st->st_size = (int64_t)(((uint64_t)i.nFileSizeHigh << 32) | i.nFileSizeLow);
    return 0;
}
static int mz_w_stat_path(const char *p, struct mz_w_stat *st, int link) {
    HANDLE h = mz_w_create(p, FILE_READ_ATTRIBUTES, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | (link ? FILE_FLAG_OPEN_REPARSE_POINT : 0));
    if (h == INVALID_HANDLE_VALUE) return mz_w_last();
    int r = mz_w_stat_handle(h, st, link);
    CloseHandle(h);
    return r;
}
static int mz_w_stat(const char *p, struct mz_w_stat *st) { return mz_w_stat_path(p, st, 0); }
static int mz_w_fstat(int fd, struct mz_w_stat *st) { return mz_w_stat_handle(mz_w_handle(fd), st, 0); }
/* When the contents of `p` last changed, in Unix milliseconds. */
static int mz_w_modified(const char *p, int64_t *ms) {
    HANDLE h = mz_w_create(p, FILE_READ_ATTRIBUTES, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    if (h == INVALID_HANDLE_VALUE) return mz_w_last();
    FILETIME t;
    BOOL ok = GetFileTime(h, NULL, NULL, &t);
    DWORD e = GetLastError();
    CloseHandle(h);
    if (!ok) return mz_w_fail(e);
    int64_t n = (int64_t)(((uint64_t)t.dwHighDateTime << 32) | t.dwLowDateTime) - 116444736000000000;
    *ms = n / 10000 - (n % 10000 < 0);
    return 0;
}
static int mz_w_path_call(const char *p, BOOL (WINAPI *call)(LPCWSTR)) {
    wchar_t *w = mz_w_path(p, 0);
    int r = call(w) ? 0 : mz_w_last();
    free(w);
    return r;
}
static int mz_w_mkdir(const char *p, int mode) {
    (void)mode;
    wchar_t *w = mz_w_path(p, 0);
    int r = CreateDirectoryW(w, NULL) ? 0 : mz_w_last();
    free(w);
    return r;
}
static int mz_w_rename(const char *from, const char *to) {
    wchar_t *a = mz_w_path(from, 0), *b = mz_w_path(to, 0);
    int r = MoveFileExW(a, b, MOVEFILE_REPLACE_EXISTING) ? 0 : mz_w_last();
    free(a);
    free(b);
    return r;
}
static int mz_w_chmod(const char *p, int mode) {
    wchar_t *w = mz_w_path(p, 0);
    DWORD a = GetFileAttributesW(w);
    int r = a == INVALID_FILE_ATTRIBUTES ||
                    !SetFileAttributesW(w, mode & 0200 ? a & ~(DWORD)FILE_ATTRIBUTE_READONLY : a | FILE_ATTRIBUTE_READONLY)
                ? mz_w_last() : 0;
    free(w);
    return r;
}
/* Remove `w` and all below it; a link, at any depth, is removed itself. The error of Windows, or 0. */
static DWORD mz_w_remove_tree(const wchar_t *w, DWORD attributes) {
    if (!(attributes & FILE_ATTRIBUTE_DIRECTORY)) return DeleteFileW(w) ? 0 : GetLastError();
    if (!(attributes & FILE_ATTRIBUTE_REPARSE_POINT)) {
        size_t n = wcslen(w);
        wchar_t *sub = mz_galloc((n + MAX_PATH + 3) * sizeof *sub);
        memcpy(sub, w, n * sizeof *w);
        wcscpy(sub + n, L"\\*");
        WIN32_FIND_DATAW d;
        HANDLE find = FindFirstFileW(sub, &d);
        DWORD e = find == INVALID_HANDLE_VALUE ? GetLastError() : 0;
        while (!e && find != INVALID_HANDLE_VALUE) {
            if (wcscmp(d.cFileName, L".") && wcscmp(d.cFileName, L"..")) {
                wcscpy(sub + n + 1, d.cFileName);
                e = mz_w_remove_tree(sub, d.dwFileAttributes);
            }
            if (!FindNextFileW(find, &d)) break;
        }
        if (find != INVALID_HANDLE_VALUE) FindClose(find);
        free(sub);
        if (e) return e;
    }
    return RemoveDirectoryW(w) ? 0 : GetLastError();
}
static int mz_w_remove_dir_all(const char *p) {
    wchar_t *w = mz_w_path(p, 1);
    DWORD a = GetFileAttributesW(w), e = 0;
    if (a == INVALID_FILE_ATTRIBUTES) e = GetLastError();
    else if (!(a & FILE_ATTRIBUTE_DIRECTORY)) e = ERROR_DIRECTORY;
    else e = mz_w_remove_tree(w, a);
    free(w);
    return e ? MZ_W32 + (int)e : 0;
}
struct mz_w_dirent { char d_name[1024]; };
typedef struct { HANDLE find; WIN32_FIND_DATAW data; int first; struct mz_w_dirent entry; } MzWDir;
static MzWDir *mz_w_opendir(const char *p) {
    size_t n = strlen(p);
    char *all = mz_galloc(n + 3);
    memcpy(all, p, n);
    memcpy(all + n, "\\*", 3);
    wchar_t *w = mz_w_path(all, 0);
    MzWDir *d = mz_galloc(sizeof *d);
    d->first = 1;
    d->find = FindFirstFileW(w, &d->data);
    DWORD e = GetLastError(), a = INVALID_FILE_ATTRIBUTES;
    w[wcslen(w) - 2] = 0;
    if (d->find == INVALID_HANDLE_VALUE) a = GetFileAttributesW(w);
    free(w);
    free(all);
    if (d->find != INVALID_HANDLE_VALUE) return d;
    free(d);
    /* a file has no entries to find, which Windows calls a path not found */
    mz_w_fail(a != INVALID_FILE_ATTRIBUTES && !(a & FILE_ATTRIBUTE_DIRECTORY) ? ERROR_DIRECTORY : e);
    return NULL;
}
static struct mz_w_dirent *mz_w_readdir(MzWDir *d) {
    if (!d->first && !FindNextFileW(d->find, &d->data)) return NULL;
    d->first = 0;
    char *name = mz_w_utf8(d->data.cFileName);
    snprintf(d->entry.d_name, sizeof d->entry.d_name, "%s", name);
    free(name);
    return &d->entry;
}
static void mz_w_closedir(MzWDir *d) {
    FindClose(d->find);
    free(d);
}
/* The path without links, as `mizan run` shows it: without the `\\?\` prefix. */
static char *mz_w_realpath(const char *p, char *none) {
    (void)none;
    HANDLE h = mz_w_create(p, FILE_READ_ATTRIBUTES, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    if (h == INVALID_HANDLE_VALUE) { mz_w_last(); return NULL; }
    wchar_t *w = mz_galloc(32768 * sizeof *w); /* the longest path there is */
    DWORD n = GetFinalPathNameByHandleW(h, w, 32768, 0);
    DWORD e = GetLastError();
    CloseHandle(h);
    if (!n || n >= 32768) { free(w); mz_w_fail(e); return NULL; }
    wchar_t *from = w;
    if (!wcsncmp(w, L"\\\\?\\UNC\\", 8)) { from = w + 6; from[0] = L'\\'; }
    else if (!wcsncmp(w, L"\\\\?\\", 4)) from = w + 4;
    char *out = mz_w_utf8(from);
    free(w);
    return out;
}
static char *mz_w_getcwd(char *out, size_t room) {
    wchar_t w[32768];
    DWORD n = GetCurrentDirectoryW(32768, w);
    if (!n || n >= 32768) { mz_w_last(); return NULL; }
    char *s = mz_w_utf8(w);
    size_t k = strlen(s);
    if (k >= room) { free(s); errno = ERANGE; return NULL; }
    memcpy(out, s, k + 1);
    free(s);
    return out;
}

/* Whether Windows reads `name`, one part of a confined path, as the name of one entry of its
 * folder and nothing else (`plain_windows_name` in stdlib.rs; change both together). */
static int mz_w_plain_name(const char *name, size_t n) {
    if (!n || memchr(name, '\\', n) || memchr(name, ':', n) || name[n - 1] == '.' || name[n - 1] == ' ') return 0;
    size_t k = 0;
    while (k < n && name[k] != '.') k++;
    while (k && name[k - 1] == ' ') k--;
    char s[8] = {0};
    if (k >= sizeof s) return 1;
    for (size_t i = 0; i < k; i++) s[i] = name[i] >= 'a' && name[i] <= 'z' ? (char)(name[i] - 32) : name[i];
    if (!strncmp(s, "COM", 3) || !strncmp(s, "LPT", 3)) {
        const char *d = s + 3;
        if (k == 4 && *d >= '0' && *d <= '9') return 0;
        if (k == 5 && d[0] == '\xc2' && (d[1] == '\xb9' || d[1] == '\xb2' || d[1] == '\xb3')) return 0;
    }
    return strcmp(s, "CON") && strcmp(s, "PRN") && strcmp(s, "AUX") && strcmp(s, "NUL") && strcmp(s, "CONIN$") && strcmp(s, "CONOUT$");
}

#undef S_ISFIFO
#define S_ISFIFO(m) (((m) & S_IFMT) == S_IFIFO)
#undef fstat
#define open(p, f, ...) mz_w_open(p, f, 0)
#define close(fd) mz_w_close(fd)
#define read(fd, p, n) mz_w_read(fd, p, n)
#define write(fd, p, n) mz_w_write(fd, p, n)
#define pread(fd, p, n, at) mz_w_pread(fd, p, n, at)
#define pwrite(fd, p, n, at) mz_w_pwrite(fd, p, n, at)
#define ftruncate(fd, n) mz_w_ftruncate(fd, n)
#define fsync(fd) mz_w_fsync(fd)
#define flock(fd, how) mz_w_flock(fd, how)
#define fstat(fd, st) mz_w_fstat(fd, st)
#undef stat
#define stat mz_w_stat /* the struct, and the function of the same name */
#define lstat(p, st) mz_w_stat_path(p, st, 1)
#define mkdir(p, mode) mz_w_mkdir(p, mode)
#define rmdir(p) mz_w_path_call(p, RemoveDirectoryW)
#define unlink(p) mz_w_path_call(p, DeleteFileW)
#define rename(a, b) mz_w_rename(a, b)
#define chmod(p, mode) mz_w_chmod(p, mode)
#define DIR MzWDir
#define dirent mz_w_dirent
#define opendir(p) mz_w_opendir(p)
#define readdir(d) mz_w_readdir(d)
#define closedir(d) mz_w_closedir(d)
#define realpath(p, out) mz_w_realpath(p, out)
#define getcwd(p, n) mz_w_getcwd(p, n)
#endif
