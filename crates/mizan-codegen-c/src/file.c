/* ---------- open files (`std.file`) ----------
 *
 * A port of `mizan-eval/src/filecall.rs`. A `FileHandle` is a `T_OS` object with a descriptor,
 * or with a file of `Fs.fake()`. `File` (std/file.mz) is a resource around it, so one task at a
 * time uses a handle; only the fake store is shared, under its mutex. */
#if MZ_OS_CAPS

#ifndef MZ_WIN
#include <sys/file.h>
#endif
#if defined(__APPLE__) && !defined(F_FULLFSYNC)
#define F_FULLFSYNC 51 /* hidden under a bare _POSIX_C_SOURCE */
#endif
#ifndef O_NOCTTY
#define O_NOCTTY 0
#endif
/* A fake file holds at most this much. */
#define MZ_FAKE_MAX ((int64_t)1 << 30)
enum { MZ_OPEN_READ, MZ_OPEN_EXISTING, MZ_OPEN_OR_CREATE, MZ_OPEN_NEW };

static V mz_file_other(MzOs *o, const char *msg) { return mz_fs_err(OSD_OTHER, &o->root, msg); }
#define MZ_CLOSED "the file is closed"
#define MZ_IS_DIR "is a directory"

/* Release what an open file holds: its descriptor, or its lock and file in the fake store. */
static void mz_file_shut(MzOs *o) {
    if (o->fd >= 0) close(o->fd); /* the lock goes with it */
    o->fd = -1;
    if (o->ino) {
        pthread_mutex_lock(&o->store->mu);
        if (o->epoch == o->store->epoch) {
            if (o->held == 1) o->ino->shared--;
            else if (o->held == 2) o->ino->excl = 0;
        }
        mz_ino_release(o->ino);
        o->ino = NULL;
        pthread_mutex_unlock(&o->store->mu);
    }
    o->held = 0;
}
static V mz_file_new(V fs, const MzS *path, int write, int fd, MzIno *ino, int64_t epoch) {
    MzOs *o = mz_os_new(OK_FILE, &mz_nfile);
    o->write = write; o->fd = fd; o->ino = ino; o->epoch = epoch;
    o->root = mz_s_of(path->p, path->n);
    if (ino) {
        o->store = OSO(fs)->store;
        __atomic_fetch_add(&o->store->rc, 1, __ATOMIC_RELAXED);
    }
    return mz_ok(mz_obj(T_OS, o));
}
/* `fs_handle_open(path, mode)`. */
static V mz_far_fs_handle_open(V r, V a0, V a1, const char *site) {
    (void)site;
    int mode = (int)a1.u.i;
    MzS p = mz_s_val(a0), t = {NULL, 0};
    MzStore *s = r.t == T_OS ? OSO(r)->store : NULL;
    int write = r.t == T_OS ? OSO(r)->write : r.u.i == CAP_FS;
    V out;
    if (!mz_fs_target(r, &p, &t)) out = mz_fs_err(OSD_ESCAPES, &p, NULL);
    else if (mode != MZ_OPEN_READ && !write) out = mz_fs_err(OSD_DENIED, &p, NULL);
    else if (s) {
        pthread_mutex_lock(&s->mu);
        MzEnt *e = mz_ent(s, t.p, t.n, 0);
        MzIno *f = e ? e->ino : NULL;
        if (!t.n || (e && e->dir)) out = mz_fs_err(OSD_OTHER, &p, MZ_IS_DIR);
        else if (f && mode == MZ_OPEN_NEW) out = mz_fs_err(OSD_EXISTS, &p, NULL);
        else if (!f && (mode <= MZ_OPEN_EXISTING || !mz_parent_ok(s, t.p, t.n))) out = mz_fs_err(OSD_NOTFOUND, &p, NULL);
        else {
            if (!f) f = mz_ent(s, t.p, t.n, 1)->ino = mz_ino_new();
            f->rc++;
            out = mz_file_new(r, &p, mode != MZ_OPEN_READ, -1, f, s->epoch);
        }
        pthread_mutex_unlock(&s->mu);
    } else if (mz_has_nul(t.p, t.n)) out = mz_fs_err(OSD_OTHER, &p, MZ_NUL_PATH);
    else {
        static const int flags[] = {O_RDONLY, O_RDWR, O_RDWR | O_CREAT, O_RDWR | O_CREAT | O_EXCL};
        /* non-blocking: opening a pipe must not wait for its other end */
        int fd = mz_open(t.p, flags[mode] | O_NONBLOCK | O_NOCTTY);
        struct stat st;
        if (fd < 0) out = errno == EISDIR ? mz_fs_err(OSD_OTHER, &p, MZ_IS_DIR) : mz_fs_errno(&p, errno);
        else if (fstat(fd, &st)) { out = mz_fs_errno(&p, errno); close(fd); }
        else if (!S_ISREG(st.st_mode)) {
            out = mz_fs_err(OSD_OTHER, &p, S_ISDIR(st.st_mode) ? MZ_IS_DIR : "not a regular file");
            close(fd);
        } else out = mz_file_new(r, &p, mode != MZ_OPEN_READ, fd, NULL, 0);
    }
    free(p.p); free(t.p);
    return out;
}
BI(fs_handle_open) { return mz_far_call(mz_far_fs_handle_open, r, a0, a1, site); }
/* Is the handle still open? A fake file is closed by `crash`. Takes the store's mutex, which
 * the caller releases with `mz_file_done`, when it is. */
static int mz_file_live(MzOs *o) {
    if (o->fd >= 0) return 1;
    if (!o->ino) return 0;
    pthread_mutex_lock(&o->store->mu);
    if (o->epoch == o->store->epoch) return 1;
    pthread_mutex_unlock(&o->store->mu);
    return 0;
}
static void mz_file_done(MzOs *o) {
    if (o->ino) pthread_mutex_unlock(&o->store->mu);
}
static V mz_far_file_read_at(V r, V a0, V a1, const char *site) {
    (void)site;
    MzOs *o = OSO(r);
    int64_t at = a0.u.i, count = a1.u.i;
    if (at < 0 || count < 0) return mz_file_other(o, "negative offset or count");
    if (!mz_file_live(o)) return mz_file_other(o, MZ_CLOSED);
    V out;
    if (o->ino) {
        int64_t len = (int64_t)o->ino->len, from = at < len ? at : len;
        out = mz_ok(mz_bytes_from(o->ino->data ? o->ino->data + from : "", count < len - from ? count : len - from));
    } else {
        MzSB b; sb_init(&b);
        char *buf = mz_galloc(65536);
        int e = 0;
        if (count > INT64_MAX - at) count = INT64_MAX - at;
        while ((int64_t)b.n < count) {
            size_t want = count - (int64_t)b.n < 65536 ? (size_t)(count - (int64_t)b.n) : 65536;
            ssize_t k = pread(o->fd, buf, want, (off_t)(at + (int64_t)b.n));
            if (k > 0) sb_put(&b, buf, (size_t)k);
            else if (k < 0 && errno == EINTR) continue;
            else { if (k < 0) e = errno; break; }
        }
        out = e ? mz_fs_errno(&o->root, e) : mz_ok(mz_bytes_from(b.n ? b.p : "", (int64_t)b.n));
        free(buf); free(b.p);
    }
    mz_file_done(o);
    return out;
}
BI(file_read_at) { return mz_far_call(mz_far_file_read_at, r, a0, a1, site); }
static V mz_far_file_write_at(V r, V a0, V a1, const char *site) {
    (void)site;
    MzOs *o = OSO(r);
    int64_t at = a0.u.i;
    size_t n;
    const char *data = mz_file_data(a1, &n);
    if (at < 0) return mz_file_other(o, "negative offset");
    if (at > INT64_MAX - (int64_t)n) return mz_file_other(o, "offset is too large");
    if (!o->write) return mz_fs_err(OSD_DENIED, &o->root, NULL);
    if (!mz_file_live(o)) return mz_file_other(o, MZ_CLOSED);
    int e = 0;
    V out;
    if (o->ino) {
        if (at + (int64_t)n > MZ_FAKE_MAX) out = mz_file_other(o, "file is too large");
        else {
            if (n) {
                o->ino->mtime = ++o->store->ticks;
                if ((size_t)at + n > o->ino->len) mz_ino_resize(o->ino, (size_t)at + n);
                memcpy(o->ino->data + at, data, n);
            }
            out = mz_ok(MZ_UNIT);
        }
    } else {
        while (n) {
            ssize_t k = pwrite(o->fd, data, n, (off_t)at);
            if (k < 0 && errno == EINTR) continue;
            if (k < 0) { e = errno; break; }
            data += k; n -= (size_t)k; at += k;
        }
        out = e ? mz_fs_errno(&o->root, e) : mz_ok(MZ_UNIT);
    }
    mz_file_done(o);
    return out;
}
BI(file_write_at) { return mz_far_call(mz_far_file_write_at, r, a0, a1, site); }
static V mz_far_file_len(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    MzOs *o = OSO(r);
    if (!mz_file_live(o)) return mz_file_other(o, MZ_CLOSED);
    V out;
    struct stat st;
    if (o->ino) out = mz_ok(mz_int((int64_t)o->ino->len));
    else out = fstat(o->fd, &st) ? mz_fs_errno(&o->root, errno) : mz_ok(mz_int((int64_t)st.st_size));
    mz_file_done(o);
    return out;
}
BI(file_len) { return mz_far_call(mz_far_file_len, r, a0, a1, site); }
static V mz_far_file_set_len(V r, V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzOs *o = OSO(r);
    int64_t n = a0.u.i;
    if (n < 0) return mz_file_other(o, "negative length");
    if (!o->write) return mz_fs_err(OSD_DENIED, &o->root, NULL);
    if (!mz_file_live(o)) return mz_file_other(o, MZ_CLOSED);
    V out;
    if (o->ino) {
        if (n > MZ_FAKE_MAX) out = mz_file_other(o, "file is too large");
        else { o->ino->mtime = ++o->store->ticks; mz_ino_resize(o->ino, (size_t)n); out = mz_ok(MZ_UNIT); }
    } else {
        int e;
        do e = ftruncate(o->fd, (off_t)n) ? errno : 0; while (e == EINTR);
        out = e ? mz_fs_errno(&o->root, e) : mz_ok(MZ_UNIT);
    }
    mz_file_done(o);
    return out;
}
BI(file_set_len) { return mz_far_call(mz_far_file_set_len, r, a0, a1, site); }
/* To the disk itself: macOS only does that with `F_FULLFSYNC`. */
static int mz_fsync(int fd, int data_only) {
    int e;
    do {
#if defined(__APPLE__)
        (void)data_only;
        e = fcntl(fd, F_FULLFSYNC) == -1 && fsync(fd) ? errno : 0;
#elif defined(__linux__)
        e = (data_only ? fdatasync(fd) : fsync(fd)) ? errno : 0;
#else
        (void)data_only;
        e = fsync(fd) ? errno : 0;
#endif
    } while (e == EINTR);
    return e;
}
static V mz_far_file_sync(V r, V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzOs *o = OSO(r);
    if (!mz_file_live(o)) return mz_file_other(o, MZ_CLOSED);
    int e = 0;
    if (o->ino) {
        MzIno *f = o->ino;
        f->synced = mz_grealloc(f->synced, f->len ? f->len : 1);
        if (f->len) memcpy(f->synced, f->data, f->len);
        f->slen = f->len;
    } else e = mz_fsync(o->fd, a0.u.i != 0);
    mz_file_done(o);
    return e ? mz_fs_errno(&o->root, e) : mz_ok(MZ_UNIT);
}
BI(file_sync) { return mz_far_call(mz_far_file_sync, r, a0, a1, site); }
/* 1 when the lock is now held, 0 when another open file holds it, -1 with `*err` set. */
static int mz_file_locking(MzOs *o, int excl, V *err) {
    int want = excl ? 2 : 1;
    if (excl && !o->write) { *err = mz_fs_err(OSD_DENIED, &o->root, NULL); return -1; }
    if (!mz_file_live(o)) { *err = mz_file_other(o, MZ_CLOSED); return -1; }
    int got = 1;
    if (o->held) {
        if (o->held != want) { *err = mz_file_other(o, "already locked the other way: unlock first"); got = -1; }
    } else if (o->ino) {
        got = !o->ino->excl && (!excl || !o->ino->shared);
        if (got) {
            if (excl) o->ino->excl = 1;
            else o->ino->shared++;
            o->held = want;
        }
    } else {
        int e;
        do e = flock(o->fd, (excl ? LOCK_EX : LOCK_SH) | LOCK_NB) ? errno : 0; while (e == EINTR);
        if (!e) o->held = want;
        else if (e == EWOULDBLOCK) got = 0;
        else { *err = mz_fs_errno(&o->root, e); got = -1; }
    }
    mz_file_done(o);
    return got;
}
BI(file_try_lock) {
    (void)a1; (void)site;
    V err;
    int got = mz_file_locking(OSO(r), a0.u.i != 0, &err);
    return got < 0 ? err : mz_ok(mz_bool(got));
}
/* `file_lock_wait(exclusive, timeout)`: nothing wakes a waiter for a lock, so it looks again,
 * after 1 ms and then up to every 20 ms, parked meanwhile. */
BI(file_lock_wait) {
    MzOs *o = OSO(r);
    int64_t until = mz_after_ms(mz_dur_arg(a1)), step = 1;
    static const int none = -1;
    for (;;) {
        V err;
        int got = mz_file_locking(o, a0.u.i != 0, &err);
        if (got < 0) return err;
        if (got || mz_timed_out(until)) return mz_ok(mz_bool(got));
        int64_t next = mz_after_ms(step);
        if (until >= 0 && until < next) next = until;
        MzPoll p = {next, -1};
        mz_out_show();
        mz_io_pause("a file lock", &none, -1, 0, &p, site);
        if (step < 20) step *= 2;
    }
}
static V mz_far_file_unlock(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    MzOs *o = OSO(r);
    if (!mz_file_live(o)) return mz_file_other(o, MZ_CLOSED);
    int e = 0;
    if (o->held) {
        if (o->ino) {
            if (o->held == 2) o->ino->excl = 0;
            else o->ino->shared--;
        } else do e = flock(o->fd, LOCK_UN) ? errno : 0; while (e == EINTR);
        o->held = 0;
    }
    mz_file_done(o);
    return e ? mz_fs_errno(&o->root, e) : mz_ok(MZ_UNIT);
}
BI(file_unlock) { return mz_far_call(mz_far_file_unlock, r, a0, a1, site); }
static V mz_far_file_close(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    mz_file_shut(OSO(r));
    return MZ_UNIT;
}
BI(file_close) { return mz_far_call(mz_far_file_close, r, a0, a1, site); }

/* `Fs.sync_dir(path)`. */
static V mz_far_fs_sync_dir(V r, V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzS p = mz_s_val(a0), t = {NULL, 0};
    MzStore *s = r.t == T_OS ? OSO(r)->store : NULL;
    V out;
    if (!mz_fs_target(r, &p, &t)) out = mz_fs_err(OSD_ESCAPES, &p, NULL);
    else if (s) {
        pthread_mutex_lock(&s->mu);
        MzEnt *d = mz_ent(s, t.p, t.n, 0);
        if (d && d->ino) out = mz_fs_errno(&p, ENOTDIR);
        else if (t.n && !(d && d->dir)) out = mz_fs_err(OSD_NOTFOUND, &p, NULL);
        else {
            for (size_t i = 0; i < s->cap; i++) {
                MzEnt *e = s->t[i];
                if (!e || !e->kn) continue;
                size_t cut = e->kn;
                while (cut && e->k[cut - 1] != '/') cut--;
                size_t par = cut ? cut - 1 : 0;
                if (par != t.n || (par && memcmp(e->k, t.p, par))) continue;
                if (e->ino) e->ino->rc++;
                mz_ino_release(e->dino);
                e->dino = e->ino; e->ddir = e->dir;
            }
            out = mz_ok(MZ_UNIT);
        }
        pthread_mutex_unlock(&s->mu);
    } else if (mz_has_nul(t.p, t.n)) out = mz_fs_err(OSD_OTHER, &p, MZ_NUL_PATH);
    else {
#ifdef MZ_WIN
        /* NTFS journals what a directory holds, and has no call to sync one */
        struct stat st;
        if (stat(t.n ? t.p : ".", &st)) out = mz_fs_errno(&p, errno);
        else out = S_ISDIR(st.st_mode) ? mz_ok(MZ_UNIT) : mz_fs_err(OSD_OTHER, &p, "Not a directory (os error 20)");
#else
        int fd = mz_open(t.n ? t.p : ".", O_RDONLY | O_DIRECTORY);
        int e = fd < 0 ? errno : mz_fsync(fd, 0);
        if (fd >= 0) close(fd);
        out = e ? mz_fs_errno(&p, e) : mz_ok(MZ_UNIT);
#endif
    }
    free(p.p); free(t.p);
    return out;
}
BI(fs_sync_dir) { return mz_far_call(mz_far_fs_sync_dir, r, a0, a1, site); }
/* `Fs.crash()` on a fake: what was not synced is lost, and open files are closed. */
static V mz_b_fs_crash(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    MzStore *s = r.t == T_OS ? OSO(r)->store : NULL;
    if (!s) mz_panic(site, "`crash` needs a fake file system (`Fs.fake`)");
    pthread_mutex_lock(&s->mu);
    s->epoch++;
    for (size_t i = 0; i < s->cap; i++) {
        MzEnt *e = s->t[i];
        if (!e) continue;
        if (e->dino) e->dino->rc++;
        mz_ino_release(e->ino);
        e->ino = e->dino; e->dir = e->ddir;
    }
    /* what is under a directory that did not survive is gone too */
    for (size_t i = 0; i < s->cap; i++) {
        MzEnt *e = s->t[i];
        if (!e || (!e->ino && !e->dir)) continue;
        for (size_t c = 1; c < e->kn; c++) {
            if (e->k[c] != '/') continue;
            MzEnt *up = mz_ent(s, e->k, c, 0);
            if (up && up->ddir) continue;
            mz_ino_release(e->ino);
            mz_ino_release(e->dino);
            e->ino = e->dino = NULL; e->dir = e->ddir = 0;
            break;
        }
    }
    for (size_t i = 0; i < s->cap; i++) {
        MzEnt *e = s->t[i];
        if (!e || !e->ino) continue;
        MzIno *f = e->ino;
        f->shared = f->excl = 0;
        f->len = 0;
        mz_ino_append(f, f->synced, f->slen);
    }
    pthread_mutex_unlock(&s->mu);
    return MZ_UNIT;
}

#endif
