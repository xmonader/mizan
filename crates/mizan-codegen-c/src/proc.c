/* ----- child processes behind `Command` (docs/process.md) -----
 * The interpreter has the same in proc.rs; change both together. */
#ifndef __wasm__
#if MZ_OS_CAPS
/* This program's ends of the pipes to a child are descriptors, on Windows sockets. */
#ifdef MZ_WIN
#define mz_fd_read(fd, p, n) mz_sys_read(fd, p, n)
#define mz_fd_write(fd, p, n) mz_sys_write(fd, p, n)
#define mz_fd_close(fd) mz_sys_close(fd)
#else
#define mz_fd_read(fd, p, n) read(fd, p, n)
#define mz_fd_write(fd, p, n) write(fd, p, n)
#define mz_fd_close(fd) close(fd)
#endif
typedef struct MzProc {
#ifdef MZ_WIN
    HANDLE process, job; /* NULL: a fake; no job: not a group of its own */
    int64_t killed;      /* the signal it was ended with here: Windows has none to report */
#endif
    int64_t pid; /* 0: a fake */
    int group, done;
    int64_t status; /* the exit status, or minus the signal, once `done` */
    int pipes[3];   /* this program's ends of the pipes to 0, 1 and 2; -1 once taken */
    int wake;       /* the waiter's end of the pipe that is ready once the program has ended */
} MzProc;

typedef struct { char *name; int status, echo; MzS out, err; } MzFakeProg;
typedef struct MzCall { struct MzCall *next; int n; MzS argv[]; } MzCall;
/* a fake and its narrowed copies share this */
typedef struct {
    int refs;
    MzFakeProg *progs;
    int64_t nprogs;
    MzCall *first, *last; /* what was started */
} MzProgs;
/* what a narrowed or fake `Process` may do */
struct MzRunner {
    MzS *only;
    int64_t nonly; /* -1: any program */
    MzProgs *fake;
};
static void mz_runner_free(MzRunner *r) {
    if (!r) return;
    for (int64_t i = 0; i < r->nonly; i++) free(r->only[i].p);
    free(r->only);
    MzProgs *f = r->fake;
    if (f && __atomic_sub_fetch(&f->refs, 1, __ATOMIC_ACQ_REL) == 0) {
        for (int64_t i = 0; i < f->nprogs; i++) { free(f->progs[i].name); free(f->progs[i].out.p); free(f->progs[i].err.p); }
        free(f->progs);
        for (MzCall *c = f->first, *next; c; c = next) {
            next = c->next;
            for (int i = 0; i < c->n; i++) free(c->argv[i].p);
            free(c);
        }
        free(f);
    }
    free(r);
}

#ifndef MZ_WIN
static void mz_proc_signal(MzProc *p, int64_t n) {
    if (p->pid > 0 && !p->done && n > 0 && n < 128) kill(p->group ? -p->pid : p->pid, (int)n);
}
static void mz_proc_reaped(MzProc *p, int st) {
    p->done = 1;
    p->status = WIFEXITED(st) ? WEXITSTATUS(st) : WIFSIGNALED(st) ? -WTERMSIG(st) : -SIGKILL;
}
/* Kill the program, unless it has ended and was waited for, and wait. */
static void mz_proc_finish(MzProc *p) {
    mz_proc_signal(p, SIGKILL);
    if (p->pid > 0 && !p->done) {
        int st = 0;
        pid_t got;
        while ((got = waitpid(p->pid, &st, 0)) < 0 && errno == EINTR) {}
        mz_proc_reaped(p, got == p->pid ? st : SIGKILL);
    }
}
#else
/* Windows has no signals: an interrupt (2), a kill (9) and a request to end (15) end the program,
 * and what it has started when it is in a job; others do nothing. */
static void mz_proc_signal(MzProc *p, int64_t n) {
    if (!p->process || p->done || (n != 2 && n != 9 && n != 15)) return;
    int running = WaitForSingleObject(p->process, 0) == WAIT_TIMEOUT;
    if (running) p->killed = n;
    if (p->job) TerminateJobObject(p->job, 1);
    else if (running) TerminateProcess(p->process, 1);
}
static void mz_proc_reaped(MzProc *p) {
    DWORD code = 1;
    GetExitCodeProcess(p->process, &code);
    p->done = 1;
    p->status = p->killed ? -p->killed : (int64_t)code;
}
/* Kill the program, unless it has ended, and wait. */
static void mz_proc_finish(MzProc *p) {
    mz_proc_signal(p, 9);
    if (p->process && !p->done) {
        WaitForSingleObject(p->process, INFINITE);
        mz_proc_reaped(p);
    }
}
#endif
static void mz_proc_free(MzNet *n) {
    MzProc *p = n->proc;
    if (!p) return;
    mz_proc_finish(p);
    for (int i = 0; i < 3; i++) if (p->pipes[i] >= 0) mz_fd_close(p->pipes[i]);
#ifdef MZ_WIN
    if (p->process) CloseHandle(p->process);
    if (p->job) CloseHandle(p->job);
#endif
    free(p);
    n->proc = NULL;
}

/* ----- what a program may be started with ----- */
static V mz_spec_get(V r, const char *name) {
    MzAgg *a = AGG(r);
    for (int i = 0; i < a->d->n; i++) if (!strcmp(a->d->fnames[i], name)) return a->f[i];
    return MZ_UNIT;
}
static int mz_s_is(const MzS *s, const char *t) { return s->n == strlen(t) && !memcmp(s->p, t, s->n); }
/* A variable through which the lookup or the loading of a program could be redirected. */
static int mz_redirects(const char *n, size_t k) {
#ifdef MZ_WIN
    if (k == 4 && !_strnicmp(n, "PATH", 4)) return 1; /* names of variables are not told by case */
#endif
    return (k == 4 && !memcmp(n, "PATH", 4)) || (k >= 3 && !memcmp(n, "LD_", 3)) || (k >= 5 && !memcmp(n, "DYLD_", 5));
}
/* Whether `r` may start `program` in `dir` with these variables changed. One that is narrowed
 * does not let the lookup or the loading of a program be redirected. */
static int mz_allows(const MzRunner *r, const MzS *program, const MzS *dir, V changed) {
    if (!r || r->nonly < 0) return 1;
    int named = 0;
    for (int64_t i = 0; i < r->nonly; i++) named |= r->only[i].n == program->n && !memcmp(r->only[i].p, program->p, program->n);
    for (int64_t i = 0; i < VEC(changed)->len; i++)
        if (mz_redirects(STR(VEC(changed)->a[i])->s, (size_t)STR(VEC(changed)->a[i])->len)) return 0;
#ifdef MZ_WIN
    const char *p = program->p;
    int sep = memchr(p, '/', program->n) || memchr(p, '\\', program->n) || memchr(p, ':', program->n);
    int whole = (program->n > 1 && mz_is_sep(p[0]) && mz_is_sep(p[1])) || (program->n > 2 && p[1] == ':' && mz_is_sep(p[2]));
#else
    int sep = memchr(program->p, '/', program->n) != NULL, whole = program->p[0] == '/';
#endif
    return named && (!dir->n || !sep || whole);
}
static MzRunner *mz_runner_of(V r) { return r.t == T_OS && OSO(r)->kind == OK_PROCESS ? OSO(r)->runner : NULL; }
static V mz_runner_value(MzRunner *run) {
    MzOs *o = mz_os_new(OK_PROCESS, &mz_nrunner);
    o->runner = run;
    return mz_obj(T_OS, o);
}
static MzRunner *mz_runner_copy(V r) {
    MzRunner *n = mz_galloc(sizeof *n), *old = mz_runner_of(r);
    memset(n, 0, sizeof *n);
    n->nonly = -1;
    if (old && old->fake) {
        n->fake = old->fake;
        __atomic_add_fetch(&n->fake->refs, 1, __ATOMIC_ACQ_REL);
    }
    return n;
}
BI(process_only) {
    UNUSED;
    MzRunner *old = mz_runner_of(r), *n = mz_runner_copy(r);
    MzVec *names = VEC(a0);
    MzS *only = mz_galloc((size_t)(names->len + 1) * sizeof *only);
    int64_t k = 0;
    for (int64_t i = 0; i < names->len; i++) {
        MzS s = mz_s_val(names->a[i]);
        int keep = !old || old->nonly < 0;
        for (int64_t j = 0; !keep && j < old->nonly; j++) keep = old->only[j].n == s.n && !memcmp(old->only[j].p, s.p, s.n);
        if (keep) only[k++] = s; else free(s.p);
    }
    n->only = only;
    n->nonly = k;
    return mz_runner_value(n);
}
static V mz_s_process_fake(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzProgs *f = mz_galloc(sizeof *f);
    memset(f, 0, sizeof *f);
    f->refs = 1;
    f->nprogs = VEC(a0)->len;
    f->progs = mz_galloc((size_t)(f->nprogs + 1) * sizeof *f->progs);
    for (int64_t i = 0; i < f->nprogs; i++) {
        V p = VEC(a0)->a[i];
        f->progs[i].name = mz_s_val(mz_spec_get(p, "name")).p;
        f->progs[i].status = (int)mz_spec_get(p, "status").u.i;
        f->progs[i].echo = mz_spec_get(p, "echo").u.i != 0;
        f->progs[i].out = mz_s_val(mz_spec_get(p, "stdout"));
        f->progs[i].err = mz_s_val(mz_spec_get(p, "stderr"));
    }
    MzRunner *n = mz_runner_copy(MZ_UNIT);
    n->fake = f;
    return mz_runner_value(n);
}
static void mz_fake_call(MzProgs *fake, const MzS *program, V args) {
    int n = (int)VEC(args)->len;
    MzCall *c = mz_galloc(sizeof *c + (size_t)(n + 1) * sizeof *c->argv);
    c->next = NULL;
    c->n = n + 1;
    c->argv[0] = mz_s_of(program->p, program->n);
    for (int i = 0; i < n; i++) c->argv[i + 1] = mz_s_val(VEC(args)->a[i]);
    mz_lock();
    if (fake->last) fake->last->next = c; else fake->first = c;
    fake->last = c;
    mz_unlock();
}
BI(process_calls) {
    UNUSED;
    MzRunner *run = mz_runner_of(r);
    if (!run || !run->fake) mz_panic(site, "`calls` needs a fake process (`Process.fake`)");
    MzVec *all = mz_vec_new(0);
    mz_lock();
    for (MzCall *c = run->fake->first; c; c = c->next) {
        MzVec *argv = mz_vec_new(0);
        for (int i = 0; i < c->n; i++) mz_vec_push(argv, mz_str(c->argv[i].p, (int64_t)c->argv[i].n));
        mz_vec_push(all, mz_obj(T_LIST, argv));
    }
    mz_unlock();
    return mz_obj(T_LIST, all);
}
static V mz_b_process_allows(V r, V a0, V a1, V a2, const char *site) {
    (void)site;
    MzS program = mz_s_val(a0), dir = mz_s_val(a1);
    int ok = mz_allows(mz_runner_of(r), &program, &dir, a2);
    free(program.p); free(dir.p);
    return mz_bool(ok);
}

/* ----- starting ----- */
#ifndef MZ_WIN
extern int posix_spawn_file_actions_addchdir_np(posix_spawn_file_actions_t *__restrict, const char *__restrict);

/* Writing to a pipe whose reader is gone fails, and does not end this program. */
static void mz_sigpipe_block(void) {
    sigset_t pipe;
    sigemptyset(&pipe); sigaddset(&pipe, SIGPIPE);
    pthread_sigmask(SIG_BLOCK, &pipe, NULL);
}
#else
static void mz_sigpipe_block(void) {}
#endif
typedef struct { int in, out, err, echo; MzS data, errors; } MzFeed;
static void mz_write_fd(int fd, const char *p, size_t n) {
    while (n) {
        ssize_t k = mz_fd_write(fd, p, n);
        if (k < 0 && errno == EINTR) continue;
        if (k <= 0) return;
        p += k; n -= (size_t)k;
    }
}
static void *mz_feed_errors(void *p) {
    MzFeed *f = p;
    mz_sigpipe_block();
    mz_write_fd(f->err, f->errors.p, f->errors.n);
    return NULL;
}
/* Writes what a pipe or a fake program is to get, on a thread of its own: the bytes to `out`
 * and `errors` to `err`, after `in` has been read to its end (and copied, for an echo). */
static void *mz_feed_thread(void *p) {
    MzFeed *f = p;
    mz_sigpipe_block();
    if (f->in >= 0) {
        char *buf = malloc(65536);
        for (;;) {
            ssize_t k = buf ? mz_fd_read(f->in, buf, 65536) : 0;
            if (k < 0 && errno == EINTR) continue;
            if (k <= 0) break;
            if (f->echo && f->out >= 0) mz_write_fd(f->out, buf, (size_t)k);
        }
        free(buf);
        mz_fd_close(f->in);
    }
    pthread_t th;
    int side = f->err >= 0 && !pthread_create(&th, NULL, mz_feed_errors, f);
    if (f->out >= 0) mz_write_fd(f->out, f->data.p, f->data.n);
    if (side) pthread_join(th, NULL);
    if (f->out >= 0) mz_fd_close(f->out);
    if (f->err >= 0) mz_fd_close(f->err);
    free(f->data.p); free(f->errors.p); free(f);
    return NULL;
}
static void mz_feed(int in, int out, int err, int echo, MzS data, MzS errors) {
    MzFeed *f = mz_galloc(sizeof *f);
    *f = (MzFeed){in, out, err, echo, data, errors};
    pthread_t th;
    pthread_attr_t at;
    pthread_attr_init(&at);
    pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
    if (pthread_create(&th, &at, mz_feed_thread, f)) {
        if (in >= 0) mz_fd_close(in);
        if (out >= 0) mz_fd_close(out);
        if (err >= 0) mz_fd_close(err);
        free(data.p); free(errors.p); free(f);
    }
    pthread_attr_destroy(&at);
}
#ifndef MZ_WIN
static void mz_nonblocking(int fd, int on) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) fcntl(fd, F_SETFL, on ? fl | O_NONBLOCK : fl & ~O_NONBLOCK);
}
/* A pipe to (`input`) or from the program: its end in `*theirs`, ours, not blocking, in
 * `*ours`. */
#else
static void mz_nonblocking(int fd, int on) { mz_set_nonblock(fd, on); }
#endif
#ifndef MZ_WIN
static int mz_child_pipe(int input, int *theirs, int *ours) {
    int fd[2], e = mz_pipe(fd);
    if (e) return e;
    *theirs = fd[input ? 0 : 1];
    *ours = fd[input ? 1 : 0];
    mz_nonblocking(*ours, 1);
    return 0;
}
#else
static int mz_child_pipe(int input, int *theirs, int *ours) {
    int fd[2];
    if (mz_sys_socketpair(fd)) return errno;
    *theirs = fd[input ? 0 : 1];
    *ours = fd[input ? 1 : 0];
    mz_nonblocking(*ours, 1);
    return 0;
}
#endif
static int mz_spec_has_nul(V spec) {
    int nul = 0;
    const char *texts[2] = {"program", "dir"};
    for (int i = 0; i < 2; i++) { MzStr *s = STR(mz_spec_get(spec, texts[i])); nul |= mz_has_nul(s->s, (size_t)s->len); }
    MzVec *args = VEC(mz_spec_get(spec, "args")), *set = VEC(mz_spec_get(spec, "set"));
    for (int64_t i = 0; i < args->len; i++) nul |= mz_has_nul(STR(args->a[i])->s, (size_t)STR(args->a[i])->len);
    for (int64_t i = 0; i < set->len; i++)
        for (int j = 0; j < 2; j++) { MzStr *s = STR(VEC(set->a[i])->a[j]); nul |= mz_has_nul(s->s, (size_t)s->len); }
    return nul;
}
#ifndef MZ_WIN
static const char *mz_env_value(char *const *env, const char *name) {
    size_t k = strlen(name);
    for (; *env; env++) if (!strncmp(*env, name, k) && (*env)[k] == '=') return *env + k + 1;
    return NULL;
}
/* Where `program` is, looked for in the `PATH` that it will have: NULL when nowhere. */
static char *mz_find_program(const char *program, char *const *env) {
    if (strchr(program, '/')) return mz_dupstr(program);
    const char *path = mz_env_value(env, "PATH");
    if (!path) path = "/usr/bin:/bin";
    while (path) {
        const char *end = strchr(path, ':');
        int n = end ? (int)(end - path) : (int)strlen(path);
        if (n && path[0] == '/') {
            char *full = mz_fmt("%.*s/%s", n, path, program);
            struct stat st;
            if (!stat(full, &st) && S_ISREG(st.st_mode) && (st.st_mode & 0111)) return full;
            free(full);
        }
        path = end ? end + 1 : NULL;
    }
    return NULL;
}
static int mz_env_order(const void *a, const void *b) {
    const char *x = *(char *const *)a, *y = *(char *const *)b;
    size_t n = strcspn(x, "="), m = strcspn(y, "=");
    return mz_s_cmp(x, n, y, m);
}
/* The environment of the program that `spec` describes; the strings from `*own` on are new. */
static char **mz_child_env(V spec, int *first_new, int *count) {
    MzVec *set = VEC(mz_spec_get(spec, "set")), *unset = VEC(mz_spec_get(spec, "unset"));
    int clear = mz_spec_get(spec, "clear").u.i != 0;
    int old = 0;
    if (!clear) while (mz_environ[old]) old++;
    char **env = mz_galloc((size_t)(old + set->len + 1) * sizeof *env);
    int n = 0;
    for (int i = 0; i < old; i++) {
        size_t k = strcspn(mz_environ[i], "=");
        int drop = 0;
        for (int64_t j = 0; j < unset->len; j++) drop |= (size_t)STR(unset->a[j])->len == k && !memcmp(STR(unset->a[j])->s, mz_environ[i], k);
        for (int64_t j = 0; j < set->len; j++) {
            MzStr *name = STR(VEC(set->a[j])->a[0]);
            drop |= (size_t)name->len == k && !memcmp(name->s, mz_environ[i], k);
        }
        if (!drop) env[n++] = mz_environ[i];
    }
    *first_new = n;
    for (int64_t j = 0; j < set->len; j++) {
        MzStr *name = STR(VEC(set->a[j])->a[0]), *value = STR(VEC(set->a[j])->a[1]);
        int later = 0;
        for (int64_t i = j + 1; i < set->len; i++) {
            MzStr *other = STR(VEC(set->a[i])->a[0]);
            later |= other->len == name->len && !memcmp(other->s, name->s, (size_t)name->len);
        }
        if (!later) env[n++] = mz_fmt("%s=%s", name->s, value->s);
    }
    env[n] = NULL;
    *count = n;
    return env;
}
/* Start the program of `spec`, whose input is the descriptor `from` (closed here) unless that
 * is -1: an errno, or -1 with `*custom` set. */
static int mz_child_start(V spec, int from, MzProc *p, const char **custom) {
    int in = (int)mz_spec_get(spec, "stdin").u.i, out = (int)mz_spec_get(spec, "stdout").u.i, errs = (int)mz_spec_get(spec, "stderr").u.i;
    MzVec *args = VEC(mz_spec_get(spec, "args")), *set = VEC(mz_spec_get(spec, "set"));
    const char *program = STR(mz_spec_get(spec, "program"))->s, *dir = STR(mz_spec_get(spec, "dir"))->s;
    int theirs[3] = {from, -1, -1}, feed = -1, e = 0;
    if (mz_spec_has_nul(spec)) { *custom = "nul byte found in provided data"; e = -1; }
    for (int64_t i = 0; !e && i < set->len; i++) {
        MzStr *name = STR(VEC(set->a[i])->a[0]);
        if (!name->len || memchr(name->s, '=', (size_t)name->len)) { *custom = "an environment variable's name is empty or holds `=`"; e = -1; }
    }
    int first_new = 0, nenv = 0;
    char **env = NULL, *found = NULL;
    if (!e) {
        env = mz_child_env(spec, &first_new, &nenv);
        found = program[0] ? mz_find_program(program, env) : NULL;
        /* a changed environment is given in the order of its names, as the interpreter's is */
        if (first_new != nenv || mz_spec_get(spec, "unset").t != T_LIST || VEC(mz_spec_get(spec, "unset"))->len || mz_spec_get(spec, "clear").u.i) {
            qsort(env, (size_t)nenv, sizeof *env, mz_env_order);
        }
        if (!e && !found) e = ENOENT;
    }
    if (!e && from >= 0) mz_nonblocking(from, 0);
    if (!e && from < 0 && in == 2) e = mz_child_pipe(1, &theirs[0], &p->pipes[0]);
    if (!e && from < 0 && in == 4) {
        int fd[2];
        e = mz_pipe(fd);
        if (!e) { theirs[0] = fd[0]; feed = fd[1]; }
    }
    if (!e && out == 2) e = mz_child_pipe(0, &theirs[1], &p->pipes[1]);
    if (!e && errs == 2) e = mz_child_pipe(0, &theirs[2], &p->pipes[2]);
    if (!e) {
        posix_spawn_file_actions_t acts;
        posix_spawnattr_t attr;
        posix_spawn_file_actions_init(&acts);
        posix_spawnattr_init(&attr);
        if (dir[0]) posix_spawn_file_actions_addchdir_np(&acts, dir);
        if (theirs[0] >= 0) posix_spawn_file_actions_adddup2(&acts, theirs[0], 0);
        else if (in != 1) posix_spawn_file_actions_addopen(&acts, 0, "/dev/null", O_RDONLY, 0);
        if (theirs[1] >= 0) posix_spawn_file_actions_adddup2(&acts, theirs[1], 1);
        else if (out != 1) posix_spawn_file_actions_addopen(&acts, 1, "/dev/null", O_WRONLY, 0);
        if (errs == 3) posix_spawn_file_actions_adddup2(&acts, 1, 2);
        else if (theirs[2] >= 0) posix_spawn_file_actions_adddup2(&acts, theirs[2], 2);
        else if (errs != 1) posix_spawn_file_actions_addopen(&acts, 2, "/dev/null", O_WRONLY, 0);
        sigset_t none, dfl;
        sigemptyset(&none); sigemptyset(&dfl); sigaddset(&dfl, SIGPIPE);
        posix_spawnattr_setsigmask(&attr, &none);
        posix_spawnattr_setsigdefault(&attr, &dfl);
        int group = mz_spec_get(spec, "group").u.i != 0;
        if (group) posix_spawnattr_setpgroup(&attr, 0);
        posix_spawnattr_setflags(&attr, (short)(POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF | (group ? POSIX_SPAWN_SETPGROUP : 0)));
        char **argv = mz_galloc((size_t)(args->len + 2) * sizeof *argv);
        argv[0] = (char *)program;
        for (int64_t i = 0; i < args->len; i++) argv[i + 1] = STR(args->a[i])->s;
        argv[args->len + 1] = NULL;
        pid_t pid = 0;
        e = posix_spawn(&pid, found, &acts, &attr, argv, env);
        free(argv);
        posix_spawn_file_actions_destroy(&acts);
        posix_spawnattr_destroy(&attr);
        if (!e) { p->pid = pid; p->group = group; }
    }
    for (int i = 0; i < 3; i++) if (theirs[i] >= 0) close(theirs[i]);
    if (feed >= 0) {
        if (e) close(feed);
        else {
            MzBytes *b = BYT(mz_spec_get(spec, "data"));
            MzS data = mz_s_of((const char *)b->p, (size_t)b->len), no = {NULL, 0};
            mz_feed(-1, feed, -1, 0, data, no);
        }
    }
    if (env) {
        /* the new strings are those of `set`, which no inherited entry has the name of */
        for (int i = 0; i < nenv; i++) {
            size_t k = strcspn(env[i], "=");
            for (int64_t j = 0; j < set->len; j++) {
                MzStr *name = STR(VEC(set->a[j])->a[0]);
                if ((size_t)name->len == k && !memcmp(name->s, env[i], k)) { free(env[i]); break; }
            }
        }
        free(env);
    }
    free(found);
    return e;
}
#else
/* A program's standard handles are pipes, which `WSAPoll` cannot wait for, and this program's
 * ends are sockets like every stream: a thread carries the bytes between the two. */
/* `own`: this program's standard input, which may be a file or `NUL`, where nothing read is the
 * end; in a pipe it is a write of nothing. */
typedef struct { HANDLE pipe; int sock, input, own; } MzPump;
static DWORD WINAPI mz_pump(LPVOID arg) {
    MzPump *m = arg;
    char *buf = malloc(65536);
    while (buf) {
        DWORD k = 0, done = 0, n;
        if (m->input) {
            ssize_t got = mz_sys_recv(m->sock, buf, 65536, 0);
            if (got <= 0) break;
            for (; done < (DWORD)got; done += n)
                if (!WriteFile(m->pipe, buf + done, (DWORD)got - done, &n, NULL)) break;
            if (done < (DWORD)got) break;
        } else {
            if (!ReadFile(m->pipe, buf, 65536, &k, NULL) || (!k && m->own)) break;
            for (ssize_t sent; done < k; done += (DWORD)sent)
                if ((sent = mz_sys_send(m->sock, buf + done, k - done, 0)) <= 0) break;
            if (done < k) break;
        }
    }
    free(buf);
    CloseHandle(m->pipe);
    mz_sys_close(m->sock);
    free(m);
    return 0;
}
/* The empty input or the output that goes nowhere, and one of this program's own streams. */
static HANDLE mz_win_nul(void) {
    HANDLE h = CreateFileW(L"NUL", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL);
    return h == INVALID_HANDLE_VALUE ? NULL : h;
}
static HANDLE mz_win_own(DWORD which) {
    HANDLE h = GetStdHandle(which), copy = NULL;
    if (h && h != INVALID_HANDLE_VALUE && DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &copy, 0, FALSE, DUPLICATE_SAME_ACCESS)) return copy;
    return mz_win_nul();
}
/* Standard input of this program as a socket, for `sys.stdin` (os.c): the thread that reads it
 * is started at the first use, so a program that reads none leaves it to the programs it starts.
 * Text of a console is read as UTF-16, which holds every character. -1 with `errno` on failure. */
static DWORD WINAPI mz_console_pump(LPVOID arg) {
    MzPump *m = arg;
    wchar_t w[4097];
    char buf[4097 * 3];
    DWORD k, held = 0;
    while (ReadConsoleW(m->pipe, w + held, 4096, &k, NULL) && k) {
        k += held;
        if (w[0] == 26) break; /* Ctrl-Z at the start of a line ends the input */
        held = w[k - 1] >= 0xD800 && w[k - 1] < 0xDC00; /* half a character */
        int n = WideCharToMultiByte(CP_UTF8, 0, w, (int)(k - held), buf, sizeof buf, NULL, NULL), sent = 0;
        for (int s; sent < n && (s = (int)mz_sys_send(m->sock, buf + sent, (size_t)(n - sent), 0)) > 0;) sent += s;
        if (sent < n) break;
        if (held) w[0] = w[k - 1];
    }
    CloseHandle(m->pipe);
    mz_sys_close(m->sock);
    free(m);
    return 0;
}
static int mz_win_stdin(void) {
    static int in = -1;
    if (in >= 0) return in;
    int fd[2];
    if (mz_sys_socketpair(fd)) return -1;
    MzPump *m = mz_galloc(sizeof *m);
    *m = (MzPump){mz_win_own(STD_INPUT_HANDLE), fd[0], 0, 1};
    DWORD mode;
    HANDLE t = CreateThread(NULL, 1 << 17, GetConsoleMode(m->pipe, &mode) ? mz_console_pump : mz_pump, m, STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    if (!t) {
        errno = MZ_W32 + (int)GetLastError();
        CloseHandle(m->pipe); mz_sys_close(fd[0]); mz_sys_close(fd[1]); free(m);
        return -1;
    }
    CloseHandle(t);
    mz_nonblocking(fd[1], 1);
    return in = fd[1];
}
/* A pipe for the program, `*theirs`, carried to or from `sock`, which the thread then owns. */
static int mz_carry(int input, int sock, HANDLE *theirs) {
    HANDLE r, w;
    if (!CreatePipe(&r, &w, NULL, 0)) { DWORD e = GetLastError(); mz_sys_close(sock); return MZ_W32 + (int)e; }
    MzPump *m = mz_galloc(sizeof *m);
    *m = (MzPump){input ? w : r, sock, input, 0};
    *theirs = input ? r : w;
    HANDLE t = CreateThread(NULL, 1 << 16, mz_pump, m, STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    if (!t) { DWORD e = GetLastError(); CloseHandle(r); CloseHandle(w); mz_sys_close(sock); free(m); return MZ_W32 + (int)e; }
    CloseHandle(t);
    return 0;
}
/* A pipe whose other side is this program's: `*ours`, not blocking. */
static int mz_carried(int input, HANDLE *theirs, int *ours) {
    int fd[2];
    if (mz_sys_socketpair(fd)) return errno;
    int e = mz_carry(input, fd[input ? 0 : 1], theirs);
    if (e) { mz_sys_close(fd[input ? 1 : 0]); return e; }
    *ours = fd[input ? 1 : 0];
    mz_nonblocking(*ours, 1);
    return 0;
}
static int mz_is_batch(const char *p) {
    size_t n = strlen(p);
    while (n && (p[n - 1] == ' ' || p[n - 1] == '.')) n--; /* Windows drops these */
    return n >= 4 && (!_strnicmp(p + n - 4, ".bat", 4) || !_strnicmp(p + n - 4, ".cmd", 4));
}
static int mz_is_file(const char *p) {
    wchar_t *w = mz_win_wide(p, strlen(p));
    DWORD a = GetFileAttributesW(w);
    free(w);
    return a != INVALID_FILE_ATTRIBUTES && !(a & FILE_ATTRIBUTE_DIRECTORY);
}
/* `name` in one of the folders of `list`; relative ones are not looked in. */
static char *mz_search(const char *list, const char *name) {
    while (list && *list) {
        const char *end = strchr(list, ';');
        int n = end ? (int)(end - list) : (int)strlen(list);
        if (n > 2 && (list[1] == ':' || (mz_is_sep(list[0]) && mz_is_sep(list[1])))) {
            char *full = mz_fmt("%.*s\\%s", n, list, name);
            if (mz_is_file(full)) return full;
            free(full);
        }
        list = end ? end + 1 : NULL;
    }
    return NULL;
}
static char *mz_win_text(const wchar_t *w) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, NULL, 0, NULL, NULL);
    char *s = mz_galloc((size_t)n + 1);
    if (n) WideCharToMultiByte(CP_UTF8, 0, w, -1, s, n, NULL, NULL);
    s[n] = 0;
    return s;
}
/* Where `program` is, as Rust's standard library looks for it: in the `PATH` given to it
 * (`given`, or NULL), beside this program, in the system's folders, then in this program's
 * `PATH`; `.exe` is added to a name without a dot. Not in the working folder. */
static char *mz_find_program(const char *program, const char *given) {
    const char *base = program;
    for (const char *c = program; *c; c++) if (mz_is_sep(*c) || *c == ':') base = c + 1;
    int dotted = strchr(base, '.') != NULL;
    if (base != program) {
        if (mz_is_file(program)) return mz_dupstr(program);
        char *exe = mz_fmt("%s.exe", program);
        if (!dotted && mz_is_file(exe)) return exe;
        free(exe);
        return NULL;
    }
    char *name = mz_fmt(dotted ? "%s" : "%s.exe", program), *found = mz_search(given, name);
    wchar_t *folders = mz_galloc(32768 * sizeof *folders);
    for (int i = 0; !found && i < 4; i++) {
        DWORD n = i == 0 ? GetModuleFileNameW(NULL, folders, 32768)
                : i == 1 ? GetSystemDirectoryW(folders, 32768)
                : i == 2 ? GetWindowsDirectoryW(folders, 32768)
                : GetEnvironmentVariableW(L"PATH", folders, 32768);
        if (!n || n >= 32768) continue;
        if (i == 0) { wchar_t *cut = wcsrchr(folders, L'\\'); if (cut) *cut = 0; }
        char *list = mz_win_text(folders);
        found = mz_search(list, name);
        free(list);
    }
    free(folders);
    free(name);
    return found;
}
/* One argument of a command line, quoted as the C runtime of the program will read it. */
static void mz_quote(MzSB *b, const char *a, size_t n, int always) {
    int quote = always || !n || memchr(a, ' ', n) || memchr(a, '\t', n);
    size_t slashes = 0;
    if (b->n) sb_puts(b, " ");
    if (quote) sb_puts(b, "\"");
    for (size_t i = 0; i < n; i++) {
        if (a[i] == '\\') slashes++;
        else {
            if (a[i] == '"') for (size_t k = 0; k <= slashes; k++) sb_puts(b, "\\");
            slashes = 0;
        }
        sb_put(b, a + i, 1);
    }
    if (quote) {
        for (size_t k = 0; k < slashes; k++) sb_puts(b, "\\");
        sb_puts(b, "\"");
    }
}
/* Names of variables are not told apart by case. */
static int mz_env_cmp(const char *a, size_t an, const char *b, size_t bn) {
    wchar_t *x = mz_win_wide(a, an), *y = mz_win_wide(b, bn);
    int r = CompareStringOrdinal(x, -1, y, -1, TRUE) - CSTR_EQUAL;
    free(x); free(y);
    return r;
}
static size_t mz_env_name(const char *e) { return *e ? 1 + strcspn(e + 1, "=") : 0; }
static int mz_env_order(const void *a, const void *b) {
    const char *x = *(char *const *)a, *y = *(char *const *)b;
    return mz_env_cmp(x, mz_env_name(x), y, mz_env_name(y));
}
/* The environment of the program that `spec` describes, as `CreateProcessW` takes it, or NULL
 * for this program's own; `*path` gets the `PATH` that `spec` sets, if it sets one. */
static wchar_t *mz_child_env(V spec, char **path, const char *site) {
    MzVec *set = VEC(mz_spec_get(spec, "set")), *unset = VEC(mz_spec_get(spec, "unset"));
    int clear = mz_spec_get(spec, "clear").u.i != 0;
    if (!clear && !set->len && !unset->len) return NULL;
    char **old = clear ? NULL : mz_win_environ(site);
    int had = 0, n = 0;
    while (old && old[had]) had++;
    char **env = mz_galloc((size_t)(had + set->len + 1) * sizeof *env);
    for (int i = 0; i < had; i++) {
        size_t k = mz_env_name(old[i]);
        int drop = 0;
        for (int64_t j = 0; j < unset->len; j++) drop |= !mz_env_cmp(STR(unset->a[j])->s, (size_t)STR(unset->a[j])->len, old[i], k);
        for (int64_t j = 0; j < set->len; j++) {
            MzStr *name = STR(VEC(set->a[j])->a[0]);
            drop |= !mz_env_cmp(name->s, (size_t)name->len, old[i], k);
        }
        if (drop) free(old[i]); else env[n++] = old[i];
    }
    free(old);
    for (int64_t j = 0; j < set->len; j++) {
        MzStr *name = STR(VEC(set->a[j])->a[0]), *value = STR(VEC(set->a[j])->a[1]);
        int later = 0;
        for (int64_t i = j + 1; i < set->len; i++) {
            MzStr *other = STR(VEC(set->a[i])->a[0]);
            later |= !mz_env_cmp(name->s, (size_t)name->len, other->s, (size_t)other->len);
        }
        if (later) continue;
        env[n++] = mz_fmt("%s=%s", name->s, value->s);
        if (!mz_env_cmp(name->s, (size_t)name->len, "PATH", 4)) *path = mz_dupstr(value->s);
    }
    qsort(env, (size_t)n, sizeof *env, mz_env_order);
    size_t room = 2;
    for (int i = 0; i < n; i++) room += strlen(env[i]) + 1; /* no more units than bytes */
    wchar_t *block = mz_galloc(room * sizeof *block), *at = block;
    for (int i = 0; i < n; i++) {
        wchar_t *w = mz_win_wide(env[i], strlen(env[i]));
        size_t k = wcslen(w) + 1;
        memcpy(at, w, k * sizeof *w);
        at += k;
        free(w);
        free(env[i]);
    }
    if (!n) *at++ = 0;
    *at = 0;
    free(env);
    return block;
}
/* Start `app` with the handles `h` as its standard streams, which are closed here, and no others
 * of this program; `*job`, when asked for, holds it and all that it starts. */
static int mz_launch(const char *app, const char *line, wchar_t *env, const char *dir, HANDLE h[3], HANDLE *job, PROCESS_INFORMATION *pi) {
    HANDLE list[3];
    DWORD n = 0;
    for (int i = 0; i < 3; i++) {
        if (!h[i]) continue;
        int seen = 0;
        for (DWORD k = 0; k < n; k++) seen |= list[k] == h[i];
        if (!seen) { SetHandleInformation(h[i], HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT); list[n++] = h[i]; }
    }
    STARTUPINFOEXW si;
    memset(&si, 0, sizeof si);
    si.StartupInfo.cb = sizeof si;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = h[0];
    si.StartupInfo.hStdOutput = h[1];
    si.StartupInfo.hStdError = h[2];
    SIZE_T room = 0;
    InitializeProcThreadAttributeList(NULL, 1, 0, &room);
    si.lpAttributeList = mz_galloc(room);
    int e = 0;
    if (!InitializeProcThreadAttributeList(si.lpAttributeList, 1, 0, &room)) e = MZ_W32 + (int)GetLastError();
    else {
        if (n && !UpdateProcThreadAttribute(si.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, list, n * sizeof *list, NULL, NULL))
            e = MZ_W32 + (int)GetLastError();
        if (!e && job) {
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits;
            memset(&limits, 0, sizeof limits);
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            *job = CreateJobObjectW(NULL, NULL);
            if (!*job || !SetInformationJobObject(*job, JobObjectExtendedLimitInformation, &limits, sizeof limits)) e = MZ_W32 + (int)GetLastError();
        }
        if (!e) {
            wchar_t *wapp = mz_win_wide(app, strlen(app)), *wline = mz_win_wide(line, strlen(line));
            wchar_t *wdir = dir[0] ? mz_win_wide(dir, strlen(dir)) : NULL;
            DWORD flags = CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT | (job ? CREATE_SUSPENDED : 0);
            if (!CreateProcessW(wapp, wline, NULL, NULL, n != 0, flags, env, wdir, &si.StartupInfo, pi)) e = MZ_W32 + (int)GetLastError();
            else {
                if (job) {
                    if (!AssignProcessToJobObject(*job, pi->hProcess)) { e = MZ_W32 + (int)GetLastError(); TerminateProcess(pi->hProcess, 1); CloseHandle(pi->hProcess); }
                    else ResumeThread(pi->hThread);
                }
                CloseHandle(pi->hThread);
            }
            free(wapp); free(wline); free(wdir);
        }
        DeleteProcThreadAttributeList(si.lpAttributeList);
    }
    free(si.lpAttributeList);
    for (DWORD k = 0; k < n; k++) CloseHandle(list[k]);
    if (e && job && *job) { CloseHandle(*job); *job = NULL; }
    return e;
}
/* Start the program of `spec`, whose input is the socket `from` (taken here) unless that is -1:
 * an errno, or -1 with `*custom` set. */
static int mz_child_start(V spec, int from, MzProc *p, const char **custom) {
    int in = (int)mz_spec_get(spec, "stdin").u.i, out = (int)mz_spec_get(spec, "stdout").u.i, errs = (int)mz_spec_get(spec, "stderr").u.i;
    MzVec *args = VEC(mz_spec_get(spec, "args")), *set = VEC(mz_spec_get(spec, "set"));
    const char *program = STR(mz_spec_get(spec, "program"))->s, *dir = STR(mz_spec_get(spec, "dir"))->s;
    int e = 0;
    if (mz_spec_has_nul(spec)) { *custom = "nul byte found in provided data"; e = -1; }
    for (int64_t i = 0; !e && i < set->len; i++) {
        MzStr *name = STR(VEC(set->a[i])->a[0]);
        if (!name->len || memchr(name->s, '=', (size_t)name->len)) { *custom = "an environment variable's name is empty or holds `=`"; e = -1; }
    }
    char *path = NULL, *found = NULL;
    wchar_t *env = NULL;
    if (!e) {
        env = mz_child_env(spec, &path, "Command");
        if (mz_is_batch(program)) { *custom = "batch files run through cmd.exe, which this program does not use"; e = -1; }
        else if (!program[0] || !(found = mz_find_program(program, path))) e = ENOENT;
    }
    HANDLE h[3] = {NULL, NULL, NULL};
    if (from >= 0) {
        if (e) mz_sys_close(from);
        else { mz_nonblocking(from, 0); e = mz_carry(1, from, &h[0]); }
    } else if (!e) {
        if (in == 2) e = mz_carried(1, &h[0], &p->pipes[0]);
        else if (in == 4) {
            int fd[2];
            if (mz_sys_socketpair(fd)) e = errno;
            else if ((e = mz_carry(1, fd[0], &h[0]))) mz_sys_close(fd[1]);
            else {
                MzBytes *b = BYT(mz_spec_get(spec, "data"));
                MzS data = mz_s_of((const char *)b->p, (size_t)b->len), no = mz_s_of("", 0);
                mz_feed(-1, fd[1], -1, 0, data, no);
            }
        } else h[0] = in == 1 ? mz_win_own(STD_INPUT_HANDLE) : mz_win_nul();
    }
    if (!e) {
        if (out == 2) e = mz_carried(0, &h[1], &p->pipes[1]);
        else h[1] = out == 1 ? mz_win_own(STD_OUTPUT_HANDLE) : mz_win_nul();
    }
    if (!e) {
        if (errs == 3) h[2] = h[1];
        else if (errs == 2) e = mz_carried(0, &h[2], &p->pipes[2]);
        else h[2] = errs == 1 ? mz_win_own(STD_ERROR_HANDLE) : mz_win_nul();
    }
    if (!e) {
        MzSB line; sb_init(&line);
        mz_quote(&line, program, strlen(program), 1);
        for (int64_t i = 0; i < args->len; i++) mz_quote(&line, STR(args->a[i])->s, (size_t)STR(args->a[i])->len, 0);
        sb_put(&line, "", 1);
        PROCESS_INFORMATION pi;
        e = mz_launch(found, line.p, env, dir, h, mz_spec_get(spec, "group").u.i ? &p->job : NULL, &pi);
        if (!e) { p->process = pi.hProcess; p->pid = pi.dwProcessId; p->group = p->job != NULL; }
        free(line.p);
    } else {
        for (int i = 0; i < 3; i++) if (h[i] && !(i == 2 && h[2] == h[1])) CloseHandle(h[i]);
    }
    free(env); free(path); free(found);
    return e;
}
/* Collects into a block of no region: the other drain is a thread of its own, and a region's
 * list of blocks is changed by one thread only. */
typedef struct { HANDLE pipe; char *p; size_t n, cap; } MzChildDrain;
static DWORD WINAPI mz_child_drain(LPVOID arg) {
    MzChildDrain *d = arg;
    char *buf = malloc(65536);
    DWORD k;
    while (buf && ReadFile(d->pipe, buf, 65536, &k, NULL)) {
        if (d->n + k > d->cap) d->p = mz_grealloc(d->p, d->cap = 2 * d->cap + 65536);
        memcpy(d->p + d->n, buf, k);
        d->n += k;
    }
    free(buf);
    CloseHandle(d->pipe);
    return 0;
}
/* `process.run` (os.c): run `argv` without a shell, collecting both outputs as they come. An
 * errno on failure, or -1 for a batch file. */
static int mz_spawn(char *const *argv, MzSB out[2], int *status) {
    if (mz_is_batch(argv[0])) return -1;
    char *found = argv[0][0] ? mz_find_program(argv[0], NULL) : NULL;
    if (!found) return ENOENT;
    HANDLE r[2] = {NULL, NULL}, h[3] = {mz_win_nul(), NULL, NULL};
    int e = 0;
    for (int i = 0; !e && i < 2; i++)
        if (!CreatePipe(&r[i], &h[i + 1], NULL, 0)) e = MZ_W32 + (int)GetLastError();
    PROCESS_INFORMATION pi;
    if (!e) {
        MzSB line; sb_init(&line);
        for (int i = 0; argv[i]; i++) mz_quote(&line, argv[i], strlen(argv[i]), !i);
        sb_put(&line, "", 1);
        e = mz_launch(found, line.p, NULL, "", h, NULL, &pi);
        free(line.p);
    } else {
        for (int i = 0; i < 3; i++) if (h[i]) CloseHandle(h[i]);
    }
    free(found);
    if (e) {
        for (int i = 0; i < 2; i++) if (r[i]) CloseHandle(r[i]);
        return e;
    }
    mz_out_show();
    MzChildDrain errors = {r[1], NULL, 0, 0}, output = {r[0], NULL, 0, 0};
    HANDLE t = CreateThread(NULL, 1 << 16, mz_child_drain, &errors, STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    mz_child_drain(&output);
    if (t) { WaitForSingleObject(t, INFINITE); CloseHandle(t); }
    else mz_child_drain(&errors);
    sb_put(&out[0], output.p, output.n);
    sb_put(&out[1], errors.p, errors.n);
    free(output.p); free(errors.p);
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    *status = (int)code;
    return 0;
}
#endif
/* A program of a fake: a thread writes what it says to the pipes. */
static int mz_fake_start(const MzFakeProg *prog, V spec, int from, MzProc *p) {
    int in = (int)mz_spec_get(spec, "stdin").u.i, out = (int)mz_spec_get(spec, "stdout").u.i, errs = (int)mz_spec_get(spec, "stderr").u.i;
    int theirs[3] = {from, -1, -1}, e = 0;
    MzS data = {NULL, 0};
    if (from >= 0) mz_nonblocking(from, 0);
    else if (in == 2) e = mz_child_pipe(1, &theirs[0], &p->pipes[0]);
    else if (in == 4) data = mz_s_of((const char *)BYT(mz_spec_get(spec, "data"))->p, (size_t)BYT(mz_spec_get(spec, "data"))->len);
    if (!e && out == 2) e = mz_child_pipe(0, &theirs[1], &p->pipes[1]);
    if (!e && errs == 2) e = mz_child_pipe(0, &theirs[2], &p->pipes[2]);
#ifndef MZ_WIN
    if (!e && errs == 3 && theirs[1] >= 0) theirs[2] = fcntl(theirs[1], F_DUPFD_CLOEXEC, 3);
#endif
    if (e) {
        for (int i = 0; i < 3; i++) if (theirs[i] >= 0) mz_fd_close(theirs[i]);
        free(data.p);
        return e;
    }
    p->done = 1;
    p->status = prog->status;
    MzS said = mz_s_of(prog->out.p, prog->out.n), errors = mz_s_of(prog->err.p, prog->err.n);
    if (data.p) {
        /* its input is in memory: an echo is put before what it says */
        if (prog->echo) {
            MzSB b; sb_init(&b);
            sb_put(&b, data.p, data.n); sb_put(&b, said.p, said.n);
            free(said.p);
            said = mz_s_of(b.p, b.n);
            free(b.p);
        }
        free(data.p);
    }
#ifdef MZ_WIN
    /* a socket has no second number for the errors: they follow the output into it */
    if (errs == 3 && theirs[1] >= 0) {
        MzSB b; sb_init(&b);
        sb_put(&b, said.p, said.n); sb_put(&b, errors.p, errors.n);
        free(said.p); free(errors.p);
        said = mz_s_of(b.p, b.n);
        errors = mz_s_of("", 0);
        free(b.p);
    }
#endif
    mz_feed(theirs[0], theirs[1], theirs[2], prog->echo, said, errors);
    return 0;
}
static V mz_far_process_start(V r, V a0, V a1, const char *site) {
    (void)site;
    MzRunner *run = mz_runner_of(r);
    MzS program = mz_s_val(mz_spec_get(a0, "program")), dir = mz_s_val(mz_spec_get(a0, "dir"));
    MzVec *changed = mz_vec_new(0);
    MzVec *set = VEC(mz_spec_get(a0, "set")), *unset = VEC(mz_spec_get(a0, "unset"));
    for (int64_t i = 0; i < unset->len; i++) mz_vec_push(changed, mz_dup(unset->a[i]));
    for (int64_t i = 0; i < set->len; i++) mz_vec_push(changed, mz_dup(VEC(set->a[i])->a[0]));
    if (mz_spec_get(a0, "clear").u.i) mz_vec_push(changed, mz_str("PATH", 4));
    V names = mz_obj(T_LIST, changed);
    V result;
    if (!mz_allows(run, &program, &dir, names)) result = mz_io_fail(&program, "this Process does not allow it");
    else {
        /* the output of the program before it, which the new one reads */
        int from = -1;
        if (VEC(a1)->len) {
            MzNet *before = NET(VEC(a1)->a[0]);
            if (before->proc) { from = before->proc->pipes[1]; before->proc->pipes[1] = -1; }
        }
        MzProc *p = mz_galloc(sizeof *p);
        memset(p, 0, sizeof *p);
        p->pipes[0] = p->pipes[1] = p->pipes[2] = -1;
        p->wake = -1;
        mz_out_flush(0); /* before what the program prints */
        const char *custom = NULL;
        int e;
        if (run && run->fake) {
            mz_fake_call(run->fake, &program, mz_spec_get(a0, "args"));
            const MzFakeProg *prog = NULL;
            for (int64_t i = 0; !prog && i < run->fake->nprogs; i++)
                if (mz_s_is(&program, run->fake->progs[i].name)) prog = &run->fake->progs[i];
            if (prog) e = mz_fake_start(prog, a0, from, p);
            else { e = ENOENT; if (from >= 0) mz_fd_close(from); }
        } else e = mz_child_start(a0, from, p, &custom);
        if (e) {
            for (int i = 0; i < 3; i++) if (p->pipes[i] >= 0) mz_fd_close(p->pipes[i]);
            free(p);
            result = e < 0 ? mz_io_fail(&program, custom) : mz_io_errno(&program, e);
        } else {
            MzNet *n = mz_net_new(NK_PROC, -1);
            n->proc = p;
            result = mz_ok(mz_obj(T_NET, n));
        }
    }
    mz_drop(names);
    free(program.p); free(dir.p);
    return result;
}
BI(process_start) { return mz_far_call(mz_far_process_start, r, a0, a1, site); }

/* ----- `ProcHandle` ----- */
BI(proc_id) { UNUSED; return mz_int(NET(r)->proc->pid); }
BI(proc_signal) { UNUSED; mz_proc_signal(NET(r)->proc, a0.u.i); return MZ_UNIT; }
static V mz_far_proc_finish(V r, V a0, V a1, const char *site) { UNUSED; mz_proc_finish(NET(r)->proc); return MZ_UNIT; }
BI(proc_finish) { return mz_far_call(mz_far_proc_finish, r, a0, a1, site); }
BI(proc_pipe) {
    UNUSED;
    MzProc *p = NET(r)->proc;
    if (a0.u.i < 0 || a0.u.i > 2 || p->pipes[a0.u.i] < 0) return mz_none();
    int fd = p->pipes[a0.u.i];
    p->pipes[a0.u.i] = -1;
    return mz_some(mz_obj(T_NET, mz_net_new(NK_PIPE, fd)));
}
#ifndef MZ_WIN
/* The status, if the program has ended: it is then waited for. */
static int mz_proc_try(MzProc *p) {
    if (!p->done && p->pid > 0) {
        int st = 0;
        if (waitpid(p->pid, &st, WNOHANG) == p->pid) mz_proc_reaped(p, st);
    }
    return p->done;
}
typedef struct { pid_t pid; int wake; } MzWaiter;
/* Waits for the program to end and leaves it to be waited for by the task. */
static void *mz_waiter(void *arg) {
    MzWaiter *w = arg;
    siginfo_t info;
    while (waitid(P_PID, (id_t)w->pid, &info, WEXITED | WNOWAIT) && errno == EINTR) {}
    close(w->wake);
    free(w);
    return NULL;
}
#else
/* The status, if the program has ended. */
static int mz_proc_try(MzProc *p) {
    if (!p->done && p->process && WaitForSingleObject(p->process, 0) == WAIT_OBJECT_0) mz_proc_reaped(p);
    return p->done;
}
typedef struct { HANDLE process; int wake; } MzWaiter;
static void *mz_waiter(void *arg) {
    MzWaiter *w = arg;
    WaitForSingleObject(w->process, INFINITE);
    CloseHandle(w->process);
    mz_fd_close(w->wake);
    free(w);
    return NULL;
}
#endif
static int mz_proc_watch(MzNet *n) {
    MzProc *p = n->proc;
    if (mz_fd(n) >= 0) return 0;
    MzWaiter *w = mz_galloc(sizeof *w);
#ifdef MZ_WIN
    int fd[2];
    if (mz_sys_socketpair(fd)) { free(w); return errno; }
    *w = (MzWaiter){NULL, fd[1]};
    /* the waiter has a handle of its own: the task may close this one first */
    DuplicateHandle(GetCurrentProcess(), p->process, GetCurrentProcess(), &w->process, 0, FALSE, DUPLICATE_SAME_ACCESS);
    int e;
#else
    int fd[2], e = mz_pipe(fd);
    if (e) { free(w); return e; }
    *w = (MzWaiter){(pid_t)p->pid, fd[1]};
#endif
    pthread_t th;
    pthread_attr_t at;
    pthread_attr_init(&at);
    pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
    e = pthread_create(&th, &at, mz_waiter, w);
    pthread_attr_destroy(&at);
    if (e) { mz_fd_close(fd[0]); mz_fd_close(fd[1]); free(w); return e; }
    int none = -1;
    if (!__atomic_compare_exchange_n(&n->fd, &none, fd[0], 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) mz_fd_close(fd[0]);
    return 0;
}
BI(proc_wait) {
    (void)a1;
    MzNet *n = NET(r);
    int block = a0.u.i != 0;
    MzPoll wait = mz_poll_for(n);
    for (;;) {
        if (mz_proc_try(n->proc)) return mz_some(mz_int(n->proc->status));
        if (!block || mz_past(&wait)) return mz_none();
        int e = mz_proc_watch(n);
        if (e) mz_panicf(site, "cannot wait for a child process: %s", strerror(e));
        int fd = mz_fd(n);
        if (!mz_io_pause("wait for a child process", &n->fd, fd, POLLIN, &wait, site)) return mz_none();
    }
}

/* `process.run` of a narrowed or fake `Process`: 1 with its result in `*out` when that is not
 * to run the program as `sys.process` does. */
static int mz_runner_run(V r, V a0, V a1, V *out) {
    MzRunner *run = mz_runner_of(r);
    if (!run) return 0;
    MzS program = mz_s_val(a0), no = {NULL, 0};
    int done = 1;
    V none = mz_list_empty();
    if (run->fake) mz_fake_call(run->fake, &program, a1);
    if (!mz_allows(run, &program, &no, none)) *out = mz_io_fail(&program, "this Process does not allow it");
    else if (run->fake) {
        const MzFakeProg *prog = NULL;
        for (int64_t i = 0; !prog && i < run->fake->nprogs; i++)
            if (mz_s_is(&program, run->fake->progs[i].name)) prog = &run->fake->progs[i];
        if (prog) {
            V f[3] = {mz_int(prog->status), mz_str(prog->out.p, (int64_t)prog->out.n), mz_str(prog->err.p, (int64_t)prog->err.n)};
            *out = mz_ok(mz_agg(T_REC, mz_os_desc[OSD_OUTPUT], f));
        } else *out = mz_io_errno(&program, ENOENT);
    } else done = 0;
    mz_drop(none);
    free(program.p);
    return done;
}
#else
static void mz_proc_free(MzNet *n) { (void)n; }
#endif
#endif /* !__wasm__ */
