//! `mizan build --profile`: instrument the C backend's output with a timing profiler
//! (docs/tooling.md).
//!
//! Every generated function that enters the call-depth counter (`mz_enter`) also pushes a frame
//! on a per-thread chain, timed with the monotonic clock, and pops it where the function leaves
//! (`mz_done:` before `mz_depth--`). The chain rides along wherever the runtime saves and
//! restores `mz_depth` (task switches, panics caught by a scope), so each task keeps its own
//! call path. Each thread counts into its own calling-context tree; at exit the trees are merged,
//! a flat table goes to stderr and the folded stacks to `mizan-profile.folded` (or the file
//! named by `MIZAN_PROFILE_OUT`).

const RUNTIME: &str = r#"
/* ---- mizan build --profile ---- */
#include <time.h>
#include <pthread.h>
typedef struct MzPT MzPT;
typedef struct MzPF { struct MzPF *up; MzPT *tree; int node; uint64_t t0, child; } MzPF;
typedef struct { int parent; const char *name; uint64_t calls, self_ns, total_ns; } MzPNode;
struct MzPT { MzPNode *nodes; int n, cap; int *hash; int hcap; struct MzPT *next; };
static _Thread_local MzPF *mz_pf_top;
static _Thread_local MzPT *mz_pt;
static MzPT *mz_pt_all;
static pthread_mutex_t mz_pt_lk = PTHREAD_MUTEX_INITIALIZER;
static uint64_t mz_pf_start;
static uint64_t mz_pf_now(void) { struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts); return (uint64_t)ts.tv_sec * 1000000000u + (uint64_t)ts.tv_nsec; }
static MzPT *mz_pt_get(void) {
    if (!mz_pt) {
        MzPT *t = calloc(1, sizeof(MzPT));
        t->cap = 256; t->nodes = calloc((size_t)t->cap, sizeof(MzPNode));
        t->hcap = 1024; t->hash = malloc(sizeof(int) * (size_t)t->hcap);
        for (int i = 0; i < t->hcap; i++) t->hash[i] = -1;
        pthread_mutex_lock(&mz_pt_lk); t->next = mz_pt_all; mz_pt_all = t; pthread_mutex_unlock(&mz_pt_lk);
        mz_pt = t;
    }
    return mz_pt;
}
static int mz_pt_node(MzPT *t, int parent, const char *name) {
    uint64_t h = ((uint64_t)(uintptr_t)name * 0x9E3779B97F4A7C15u) ^ (uint64_t)(parent + 1) * 0xC2B2AE3D27D4EB4Fu;
    for (int i = (int)(h & (uint64_t)(t->hcap - 1));; i = (i + 1) & (t->hcap - 1)) {
        int k = t->hash[i];
        if (k < 0) break;
        if (t->nodes[k].parent == parent && t->nodes[k].name == name) return k;
    }
    if (t->n + 1 > t->hcap / 2) {
        int nh = t->hcap * 2; int *hs = malloc(sizeof(int) * (size_t)nh);
        for (int i = 0; i < nh; i++) hs[i] = -1;
        for (int k = 0; k < t->n; k++) {
            uint64_t g = ((uint64_t)(uintptr_t)t->nodes[k].name * 0x9E3779B97F4A7C15u) ^ (uint64_t)(t->nodes[k].parent + 1) * 0xC2B2AE3D27D4EB4Fu;
            int i = (int)(g & (uint64_t)(nh - 1));
            while (hs[i] >= 0) i = (i + 1) & (nh - 1);
            hs[i] = k;
        }
        free(t->hash); t->hash = hs; t->hcap = nh;
        return mz_pt_node(t, parent, name);
    }
    if (t->n == t->cap) { t->cap *= 2; t->nodes = realloc(t->nodes, sizeof(MzPNode) * (size_t)t->cap); }
    int k = t->n++;
    t->nodes[k] = (MzPNode){parent, name, 0, 0, 0};
    int i = (int)(h & (uint64_t)(t->hcap - 1));
    while (t->hash[i] >= 0) i = (i + 1) & (t->hcap - 1);
    t->hash[i] = k;
    return k;
}
static void mz_pf_enter(MzPF *f, const char *name) {
    MzPT *t = mz_pt_get();
    /* A caller counted on another thread (a task that moved) starts a new root here. */
    int parent = (mz_pf_top && mz_pf_top->tree == t) ? mz_pf_top->node : -1;
    f->up = mz_pf_top; f->tree = t; f->node = mz_pt_node(t, parent, name); f->child = 0;
    mz_pf_top = f;
    f->t0 = mz_pf_now();
}
static void mz_pf_leave(MzPF *f) {
    uint64_t d = mz_pf_now() - f->t0;
    MzPT *t = mz_pt_get();
    if (f->tree == t) {
        MzPNode *n = &t->nodes[f->node];
        n->calls++; n->total_ns += d; n->self_ns += d > f->child ? d - f->child : 0;
    }
    if (f->up) f->up->child += d;
    mz_pf_top = f->up;
}
typedef struct { const char *name; uint64_t calls, self_ns, total_ns; } MzPRow;
static int mz_prow_cmp(const void *a, const void *b) {
    const MzPRow *x = a, *y = b;
    return x->self_ns < y->self_ns ? 1 : x->self_ns > y->self_ns ? -1 : strcmp(x->name, y->name);
}
static void mz_pf_path(MzPT *t, int k, char *buf, size_t cap) {
    int chain[512], n = 0;
    while (k >= 0 && n < 512) { chain[n++] = k; k = t->nodes[k].parent; }
    size_t len = 0; buf[0] = 0;
    for (int i = n - 1; i >= 0; i--) {
        int w = snprintf(buf + len, cap - len, "%s%s", i == n - 1 ? "" : ";", t->nodes[chain[i]].name);
        if (w < 0 || (size_t)w >= cap - len) break;
        len += (size_t)w;
    }
}
static void mz_pf_report(void) {
    /* Calls still running on this thread (a panic, or `exit` from inside) end now. */
    while (mz_pf_top) mz_pf_leave(mz_pf_top);
    uint64_t wall = mz_pf_now() - mz_pf_start;
    const char *path = getenv("MIZAN_PROFILE_OUT");
    if (!path || !*path) path = "mizan-profile.folded";
    FILE *fo = fopen(path, "w");
    MzPRow *rows = NULL; int nr = 0, cr = 0;
    pthread_mutex_lock(&mz_pt_lk);
    for (MzPT *t = mz_pt_all; t; t = t->next) {
        char buf[8192];
        for (int k = 0; k < t->n; k++) {
            MzPNode *n = &t->nodes[k];
            if (fo && n->calls) { mz_pf_path(t, k, buf, sizeof buf); fprintf(fo, "%s %llu\n", buf, (unsigned long long)(n->self_ns / 1000)); }
            /* total time counts a call once even when the function recurses */
            int rec = 0;
            for (int p = n->parent; p >= 0; p = t->nodes[p].parent) if (t->nodes[p].name == n->name) { rec = 1; break; }
            int r = 0;
            while (r < nr && rows[r].name != n->name) r++;
            if (r == nr) { if (nr == cr) { cr = cr ? cr * 2 : 64; rows = realloc(rows, sizeof(MzPRow) * (size_t)cr); } rows[nr++] = (MzPRow){n->name, 0, 0, 0}; }
            rows[r].calls += n->calls; rows[r].self_ns += n->self_ns;
            if (!rec) rows[r].total_ns += n->total_ns;
        }
    }
    pthread_mutex_unlock(&mz_pt_lk);
    if (fo) fclose(fo);
    if (nr > 1) qsort(rows, (size_t)nr, sizeof(MzPRow), mz_prow_cmp);
    fprintf(stderr, "profile: %.3f ms wall clock, %d functions\n%12s %7s %12s %10s  function\n", (double)wall / 1e6, nr, "self ms", "self %", "total ms", "calls");
    for (int r = 0; r < nr && r < 25; r++)
        fprintf(stderr, "%12.3f %6.1f%% %12.3f %10llu  %s\n", (double)rows[r].self_ns / 1e6, wall ? 100.0 * (double)rows[r].self_ns / (double)wall : 0.0, (double)rows[r].total_ns / 1e6, (unsigned long long)rows[r].calls, rows[r].name);
    fprintf(stderr, "folded stacks: %s (for flamegraph.pl, inferno or speedscope)\n", path);
    free(rows);
}
__attribute__((constructor)) static void mz_pf_init(void) { mz_pf_start = mz_pf_now(); atexit(mz_pf_report); }
/* ---- end of the profiler ---- */
"#;

/// The Mizan-level name of a generated C function: `f17_add` is `add`, `lam22` a lambda.
fn display_name(c: &str) -> String {
    let strip = |s: &str, p: &str| -> Option<String> {
        let r = s.strip_prefix(p)?;
        let d = r.chars().take_while(|c| c.is_ascii_digit()).count();
        (d > 0).then(|| r[d..].trim_start_matches('_').to_string())
    };
    if let Some(n) = strip(c, "f") {
        return n;
    }
    if c.starts_with("lam") && c[3..].chars().all(|d| d.is_ascii_digit()) && c.len() > 3 {
        return format!("<lambda {}>", &c[3..]);
    }
    if let Some(n) = strip(c, "act") {
        return n.replacen('_', ".", 1);
    }
    c.to_string()
}

/// Instrument C from `mizan_codegen_c::compile`. Fails (with a reason) when the runtime does not
/// have the shape this relies on, rather than build a program that profiles wrongly.
pub fn instrument(c: &str) -> Result<String, String> {
    let anchor = "static _Thread_local int64_t mz_depth;";
    if !c.contains(anchor) || !c.contains("#define MZ_THREADS") && !c.contains("pthread") {
        return Err("the generated runtime does not have the call-depth counter the profiler hooks into".into());
    }
    let mut out = String::with_capacity(c.len() + RUNTIME.len() + c.len() / 8);
    let mut names: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let mut entered = false;
    for line in c.lines() {
        if let Some(rest) = line.strip_prefix("static V ").or_else(|| line.strip_prefix("static void ")).or_else(|| line.strip_prefix("static int ")) {
            if let Some(p) = rest.find('(') {
                let name = &rest[..p];
                if line.ends_with('{') && name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                    cur = Some(name.to_string());
                    entered = false;
                }
            }
        }
        if line.trim() == "mz_enter(site);" {
            if let Some(n) = &cur {
                let k = names.len();
                names.push(display_name(n));
                out += &format!("{line} MzPF mz_pf; mz_pf_enter(&mz_pf, mz_pf_names[{k}]);\n");
                entered = true;
                continue;
            }
        }
        if line == "mz_depth--;" && entered {
            out += "mz_pf_leave(&mz_pf);\n";
        }
        out += line;
        out.push('\n');
    }
    if names.is_empty() {
        return Err("no instrumentable functions in the generated C".into());
    }
    // The chain moves with `mz_depth` wherever the runtime saves or restores it.
    let mut s = out;
    s = replace_all_re(&s, "->depth = mz_depth;", |obj| format!("{obj}->depth = mz_depth; {obj}->pf = mz_pf_top;"));
    s = replace_assign(&s);
    s = s.replace("mz_depth = 0;", "mz_depth = 0; mz_pf_top = NULL;");
    s = s.replacen("    int64_t depth, ds;\n", "    int64_t depth, ds;\n    void *pf;\n", 1);
    s = s.replacen("    int64_t depth;\n    int hdepth;\n", "    int64_t depth;\n    void *pf;\n    int hdepth;\n", 1);
    let table = format!("static const char *const mz_pf_names[] = {{{}}};\n", names.iter().map(|n| format!("\"{}\"", n.replace('\\', "\\\\").replace('"', "\\\""))).collect::<Vec<_>>().join(", "));
    // The profiler's code goes after the runtime's declarations (it uses pthreads and stdio).
    let at = s.find(anchor).map(|i| i + anchor.len() + 1).unwrap_or(0);
    s.insert_str(at, &format!("{RUNTIME}{table}"));
    Ok(s)
}

/// `X->depth = mz_depth;` for every identifier `X`.
fn replace_all_re(s: &str, pat: &str, f: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(pat) {
        let before = &rest[..i];
        let start = before.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map(|k| k + 1).unwrap_or(0);
        let obj = &before[start..];
        out += &before[..start];
        if obj.is_empty() {
            out += pat;
        } else {
            out += &f(obj);
        }
        rest = &rest[i + pat.len()..];
    }
    out += rest;
    out
}

/// `mz_depth = X->depth;` becomes `mz_depth = X->depth; mz_pf_top = X->pf;`.
fn replace_assign(s: &str) -> String {
    let pat = "mz_depth = ";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(pat) {
        out += &rest[..i + pat.len()];
        rest = &rest[i + pat.len()..];
        let obj_end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(0);
        let obj = &rest[..obj_end];
        if !obj.is_empty() && rest[obj_end..].starts_with("->depth;") {
            out += &format!("{obj}->depth; mz_pf_top = {obj}->pf;");
            rest = &rest[obj_end + "->depth;".len()..];
        }
    }
    out += rest;
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert_eq!(super::display_name("f17_add"), "add");
        assert_eq!(super::display_name("act68_Counter_h0"), "Counter.h0");
        assert_eq!(super::display_name("lam22"), "<lambda 22>");
    }
}
