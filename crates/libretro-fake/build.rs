//! Builds `c/fake.c` three times: different symbol prefix, name and pixel
//! format each (1 = XRGB8888, 2 = RGB565, 0 = 0RGB1555), all linked into
//! one binary, which only works because of `libretro-build`'s renaming.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let vendored = manifest.join("../libretro-sys/vendor");
    println!("cargo:rerun-if-changed=c/fake.c");
    for (prefix, name, format) in [
        ("fake_xrgb", "Fake XRGB", "1"),
        ("fake_565", "Fake 565", "2"),
        ("fake_1555", "Fake 1555", "0"),
    ] {
        libretro_build::Core::new(prefix)
            .root("c")
            .c_sources(&["fake.c"])
            .includes(&[vendored.clone()])
            .define("FAKE_NAME", &format!("\"{name}\""))
            .define("FAKE_FORMAT", format)
            .build();
    }
}
