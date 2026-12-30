// Closures, hashes of closures, and higher-order functions.
let counter = fn(start) { {"get": fn() { start }, "next": fn() { counter(start + 1) }} };
puts(counter(5)["next"]()["next"]()["get"]())
let compose = fn(f, g) { fn(x) { g(f(x)) } };
let inc = fn(x) { x + 1 };
let dbl = fn(x) { x * 2 };
puts(compose(inc, dbl)(5), compose(dbl, inc)(5))
let range = fn(a, b) { if (a < b) { let tail = range(a + 1, b); push(tail, a) } else { [] } };
let r = range(0, 10);
puts(r, len(r))
let fib = fn(n) { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } };
puts(fib(18))
let adders = [fn(x) { x }, fn(x) { x + 1 }];
puts(adders[1](adders[0](41)))
let outer = fn(a) { let mid = fn() { let inner = fn() { a + a }; inner() }; mid() };
puts(outer(21))
"done"
