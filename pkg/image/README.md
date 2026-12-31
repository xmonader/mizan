# pkg/image: PNG, JPEG and GIF, resizing and orientation

```mizan
module main

import image.codec.{Pictures}
import image.picture.{Image}
import image.png.{Png}
import image.resize.{resize, Filter}

fn main(sys: System) -> Unit {
  var drawn = Image.new(4, height: 2)
  drawn.set(0, y: 0, color: (255, 0, 0, 255))
  let file = Png.encode(drawn)
  match Pictures.decode(file) {
    Ok(p) => sys.out.print_line("${p.width}x${p.height}")
    Err(e) => sys.err.print_line(e.message)
  }
  match Png.decode(file) {
    Ok(p) => {
      let small = resize(p.image, width: 2, height: 1, filter: Filter.Lanczos)
      sys.out.print_line("${small.width}x${small.height}")
    }
    Err(e) => sys.err.print_line(e.message)
  }
}
```

| Module | What is in it |
|---|---|
| `image.picture` | `Image` (8-bit RGBA): `new`, `get`, `set`, `crop`, `oriented`; `ImageError` |
| `image.codec` | `Pictures.decode(data)`: any of the formats, turned as its Exif data says |
| `image.png` | `Png.decode` (every colour type and depth, interlaced too), `Png.encode` |
| `image.jpeg`, `image.jpeg_encode` | `Jpeg.decode` (baseline and progressive; grey, colour, CMYK), `Jpeg.encode` (baseline, with a quality) |
| `image.gif` | `Gif.decode` (the first frame), `Gif.frames` with their delays |
| `image.resize` | `resize` with `Lanczos`, `Box` or `Nearest` |

**Untrusted files.** No bytes make a decoder panic: it answers with an `ImageError`. The size is
compared with `max_pixels` (40 million unless said) before anything of that size is made, PNG data
is decompressed to no more than the size calls for, the frames of a GIF together are under the same
bound, and a progressive JPEG has at most 100 scans. A decoded picture takes four bytes a pixel, and
decoding a JPEG about as much again while it works.

**What comes out.** PNG and JPEG decoding give the same pixels as Pillow, which uses libpng and
libjpeg (their defaults: the accurate integer transform and smooth upsampling). Samples of 16 bits
are cut to 8, and colour profiles and gamma are not applied. The colour of a fully transparent pixel
of a GIF is not kept. Not read: arithmetic, lossless and 12-bit JPEG, animated PNG (its still
picture is), WebP, TIFF. Not written: GIF, progressive JPEG, palette PNG, Exif.

A 1600x1200 photograph, `--release`, one core of an ordinary machine: JPEG read in about 0.1 s and
written in 0.2 s, PNG read in 0.1 s and written in 0.7 s. Pillow, with libjpeg-turbo and its
processor instructions, reads that JPEG 7 times as fast and writes it 30 times as fast, and is twice
as fast with PNG.

[`example`](example) makes thumbnails. The tests are in [`tests`](tests):
`mizan pkg lock pkg/image/tests && mizan run pkg/image/tests`; their pictures are made by
[`tools/gen_testdata.py`](tools/gen_testdata.py).
