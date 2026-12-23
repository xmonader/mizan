/* ---------- TLS (std.tls) in native programs: not linked in this build ---------- */
static void mz_tls_free(MzNet *n) { (void)n; }
static int mz_tls_fill(MzNet *n, MzPoll *p, const char *site, V *out) { (void)n; (void)p; (void)site; *out = mz_net_closed(); return -1; }
static int mz_tls_write(MzNet *n, const char *data, int64_t len, const char *site, V *out) { (void)n; (void)data; (void)len; (void)site; *out = mz_net_closed(); return -1; }
static void mz_tls_shutdown(MzNet *n, const char *site) { (void)n; (void)site; }
