let fib = fn(x) {
  if (x < 2) { x } else { fib(x - 1) + fib(x - 2) }
};
puts(fib(30));
