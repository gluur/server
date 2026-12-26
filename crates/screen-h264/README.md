# screen-h264

This is a copy. The encoder has a repository of its own, `pi-h264/encoder`, and changes go there first. The copy is from commit `9b31065`; only `Cargo.toml` and this file differ.

An H.264 encoder for computer screens, in Rust without unsafe code. It is a first version. On a Raspberry Pi 4 it makes 47 to 120 pictures per second at 1080p with three threads.

- **Unchanged blocks cost nearly nothing.** They are encoded again only to make them sharper, with the data that is left.
- **Scrolling is found**, also by odd numbers of lines. Other movement is found near by, in whole pixels.
- **Several threads** each encode a group of rows.
- **The amount of data** is kept on average. A complete picture may take about a third of a second of the line, and is made coarser if it comes out much larger. At the coarsest it can still be more on a very slow line. The next pictures sharpen it.

It writes Constrained Baseline, level 4.2, without the deblocking filter. The coding tables and transforms come from `rusty_h264-common`.

```rust
let mut e = Encoder::new(Config { width: 1920, height: 1080, kbps: 5000, fps: 30, threads: 3 })?;
let stream = e.encode(&planes)?;   // A picture as I420. The first one is complete.
e.request_complete();              // For a new viewer.
e.is_sharp();                      // An unchanged picture need not be encoded any more.
```

`cargo test` encodes changing pictures and checks that a decoder shows exactly what the encoder expects. For the speed:

```bash
../bench/screen typing 1920 1080 60 | cargo run --release --example speed 1920 1080 5000 3
```

## Not there yet

- Not tried in a browser.
- New pictures are predicted only in blocks of 16x16. Smaller ones would need less data for text.
- When the whole picture moves, one picture can still take several times its share of the data.
- Films and games were not measured.
