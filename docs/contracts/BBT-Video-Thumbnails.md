# Video thumbnails

`bbt --json thumbnail INPUT OUTPUT --style STYLE` renders artwork from a local input
and publishes the finished image. It returns a schema-versioned object with the
output path, MIME type, byte count, and selected timestamp in milliseconds.
A still image has a null timestamp. Failures exit nonzero and report to stderr.

| Style | Output | Selection and geometry |
| --- | --- | --- |
| `sync-crop` | JPEG | Fill and crop to `--width` and `--height`. |
| `sync-fit` | JPEG | Fit inside the requested bounds with rotation-aware dimensions, no cropping or upscaling. |
| `library-cover` | JPEG | Fit inside 640×640, correcting pixel aspect ratio. Uses JPEG quantizer 4 and a three-second sampling budget. |

Sync samples 10%, 25%, 50%, and 75% of the reported duration. With unknown duration
it samples at 1, 3, 6, 10, 20, and 30 seconds, or only at zero when
`--unknown-duration-start` is supplied for macOS Sync. Sync supports `--still-image`
and a normalized `--quality` setting. Library cover generation takes an optional
`--duration-milliseconds` and caps its first percentage sample at six seconds.
Both workflows prefer the first frame that passes their near-black check and
retain the brightest sampled frame as the fallback.

`bbt --json extract-artwork INPUT OUTPUT --allow-missing` returns `status: "written"`
on success and `status: "missing"` when the probe found no attached picture.
The missing result leaves the output untouched. Actual probe and extraction
errors still exit nonzero. Existing unflagged callers retain their CLI behavior.
