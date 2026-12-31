/* ----- child processes behind `Command` (docs/process.md) -----
 * The interpreter has the same in proc.rs; change both together. */
#ifndef __wasm__
#if MZ_OS_CAPS && !defined(MZ_WIN)
typedef struct MzProc {
    pid_t pid; /* 0: a fake */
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
static void mz_proc_free(MzNet *n) {
    MzProc *p = n->proc;
    if (!p) return;
    mz_proc_finish(p);
    for (int i = 0; i < 3; i++) if (p->pipes[i] >= 0) close(p->pipes[i]);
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
    return named && (!dir->n || !memchr(program->p, '/', program->n) || program->p[0] == '/');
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
extern int posix_spawn_file_actions_addchdir_np(posix_spawn_file_actions_t *__restrict, const char *__restrict);

/* Writing to a pipe whose reader is gone fails, and does not end this program. */
static void mz_sigpipe_block(void) {
    sigset_t pipe;
    sigemptyset(&pipe); sigaddset(&pipe, SIGPIPE);
    pthread_sigmask(SIG_BLOCK, &pipe, NULL);
}
typedef struct { int in, out, err, echo; MzS data, errors; } MzFeed;
static void mz_write_fd(int fd, const char *p, size_t n) {
    while (n) {
        ssize_t k = write(fd, p, n);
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
            ssize_t k = buf ? read(f->in, buf, 65536) : 0;
            if (k < 0 && errno == EINTR) continue;
            if (k <= 0) break;
            if (f->echo && f->out >= 0) mz_write_fd(f->out, buf, (size_t)k);
        }
        free(buf);
        close(f->in);
    }
    pthread_t th;
    int side = f->err >= 0 && !pthread_create(&th, NULL, mz_feed_errors, f);
    if (f->out >= 0) mz_write_fd(f->out, f->data.p, f->data.n);
    if (side) pthread_join(th, NULL);
    if (f->out >= 0) close(f->out);
    if (f->err >= 0) close(f->err);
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
        if (in >= 0) close(in);
        if (out >= 0) close(out);
        if (err >= 0) close(err);
        free(data.p); free(errors.p); free(f);
    }
    pthread_attr_destroy(&at);
}
static void mz_nonblocking(int fd, int on) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) fcntl(fd, F_SETFL, on ? fl | O_NONBLOCK : fl & ~O_NONBLOCK);
}
/* A pipe to (`input`) or from the program: its end in `*theirs`, ours, not blocking, in
 * `*ours`. */
static int mz_child_pipe(int input, int *theirs, int *ours) {
    int fd[2], e = mz_pipe(fd);
    if (e) return e;
    *theirs = fd[input ? 0 : 1];
    *ours = fd[input ? 1 : 0];
    mz_nonblocking(*ours, 1);
    return 0;
}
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
    if (!e && errs == 3 && theirs[1] >= 0) theirs[2] = fcntl(theirs[1], F_DUPFD_CLOEXEC, 3);
    if (e) {
        for (int i = 0; i < 3; i++) if (theirs[i] >= 0) close(theirs[i]);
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
            else { e = ENOENT; if (from >= 0) close(from); }
        } else e = mz_child_start(a0, from, p, &custom);
        if (e) {
            for (int i = 0; i < 3; i++) if (p->pipes[i] >= 0) close(p->pipes[i]);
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
static int mz_proc_watch(MzNet *n) {
    MzProc *p = n->proc;
    if (mz_fd(n) >= 0) return 0;
    int fd[2], e = mz_pipe(fd);
    if (e) return e;
    MzWaiter *w = mz_galloc(sizeof *w);
    *w = (MzWaiter){p->pid, fd[1]};
    pthread_t th;
    pthread_attr_t at;
    pthread_attr_init(&at);
    pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
    e = pthread_create(&th, &at, mz_waiter, w);
    pthread_attr_destroy(&at);
    if (e) { close(fd[0]); close(fd[1]); free(w); return e; }
    int none = -1;
    if (!__atomic_compare_exchange_n(&n->fd, &none, fd[0], 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) close(fd[0]);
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
