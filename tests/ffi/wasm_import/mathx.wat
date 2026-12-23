;; The module `mathx` that tests/ffi/wasm_import imports from. `wide` returns its argument
;; unextended, so the caller must narrow the UInt8 result itself.
(module
  (func (export "twice") (param i32) (result i32) (i32.mul (local.get 0) (i32.const 2)))
  (func (export "half") (param f64) (result f64) (f64.mul (local.get 0) (f64.const 0.5)))
  (func (export "wide") (param i64) (result i32) (i32.wrap_i64 (local.get 0))))
