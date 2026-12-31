# Third-party code

Parts of the files listed here are ported from [Blood](https://github.com/anomalyco/blood) and are
used under its MIT license:

## Files

## fdlibm

`sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sinh`, `cosh`, `tanh`, `exp` (and the `expm1`
behind the hyperbolic functions and `expm1()`), `ln`, `log10` and `log1p` in
`crates/mizan-check/src/core.mz` are ported from
fdlibm 5.3. The step of `cbrt` follows FreeBSD's version of it.

```
Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.

Developed at SunSoft, a Sun Microsystems, Inc. business.
Permission to use, copy, modify, and distribute this
software is freely granted, provided that this notice
is preserved.
```

## ARM optimized-routines

`Float64.pow` (`crates/mizan-eval/src/pow.rs` and `mz_pow` in `crates/mizan-codegen-c/src/std.c`)
is Mizan's own code, with tables computed for it, but its design (the split of the argument, the
two tables and the rounding of subnormal results) follows `pow` of
[ARM optimized-routines](https://github.com/ARM-software/optimized-routines).

```
Copyright (c) 2018, Arm Limited.
SPDX-License-Identifier: MIT OR Apache-2.0 WITH LLVM-exception
```

## Blood license

MIT License

Copyright (c) 2026 Anomaly

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
