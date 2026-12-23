/* Stack-switching stubs for wasm32-wasi modules that use tasks (docs/wasm.md).
 *
 * C cannot express WebAssembly continuations, so these functions are placeholders: after
 * linking, `wasm_ss.rs` replaces their bodies with `cont.new`, `resume` and `suspend`
 * instructions, finding them by their export names. They live in their own translation unit
 * so the compiler cannot fold their placeholder bodies into their callers. */
__attribute__((export_name("mz_ss_new"))) int mz_ss_new(int slot) { return slot; }
__attribute__((export_name("mz_ss_resume"))) int mz_ss_resume(int slot) { return slot + 1; }
__attribute__((export_name("mz_ss_suspend"))) void mz_ss_suspend(void) {}
__attribute__((export_name("mz_ss_drop"))) void mz_ss_drop(int slot) { (void)slot; }
