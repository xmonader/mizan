let add = fn(a, b) { a + b };
puts(add(1, 2 * 3), 10 / 3, -5 + 2, !true, !!5, 1 < 2, 1 == 1, "a" != "b")
puts("Hello" + " " + "World", len("héllo"), len([1, 2, 3]))
let newAdder = fn(x) { fn(y) { x + y } };
let addTwo = newAdder(2);
puts(addTwo(3), newAdder(10)(1))
let arr = [1, 2 * 2, 3 + 3];
puts(arr, arr[0], arr[1 + 1], arr[5], arr[-1], first(arr), last(arr), rest(arr), push(arr, 4), arr)
puts(rest([]), first([]), last([]))
let h = {"one": 10 - 9, "two": 1 + 1, true: 5, 4: [fn(x){x}]};
puts(h["one"], h["two"], h[true], h[false], h[4][0](7), {1: 2, "a": {}})
let map = fn(arr, f) {
  let iter = fn(arr, acc) {
    if (len(arr) == 0) { acc } else { iter(rest(arr), push(acc, f(first(arr)))) }
  };
  iter(arr, []);
};
let reduce = fn(arr, initial, f) {
  let iter = fn(arr, result) {
    if (len(arr) == 0) { result } else { iter(rest(arr), f(result, first(arr))) }
  };
  iter(arr, initial);
};
let sum = fn(arr) { reduce(arr, 0, fn(a, b) { a + b }) };
puts(map([1, 2, 3, 4], fn(x) { x * 2 }), sum([1, 2, 3, 4, 5]))
let early = fn() { if (true) { if (true) { return 10; } return 1; } };
puts(early(), 1 + if (false) { 2 } else { 3 }, if (false) { 1 })
let wrapper = fn() {
  let countDown = fn(x) { if (x == 0) { return 0; } else { countDown(x - 1); } };
  countDown(1);
};
puts(wrapper())
let isEven = fn(n) { if (n == 0) { true } else { isOdd(n - 1) } };
let isOdd = fn(n) { if (n == 0) { false } else { isEven(n - 1) } };
puts(isEven(10), isOdd(7))
let nest = fn(a) { fn(b) { fn(c) { fn(d) { a + b + c + d } } } };
puts(nest(1)(2)(3)(4), len, fn(x){x})
let x = 9223372036854775807;
puts(x + 1, (-x - 1) / -1)
let a = 1; let a = a + 1; puts(a)
