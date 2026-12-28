//! Compiles `glue.c` against the headers of `mpp`, if the feature is on.

fn main() {
    println!("cargo::rerun-if-env-changed=GLUUR_MPP");
    if std::env::var_os("CARGO_FEATURE_MPP").is_none() {
        return;
    }
    let mpp =
        std::env::var("GLUUR_MPP").expect("GLUUR_MPP is the folder that tools/mpp/build.sh made");
    println!("cargo::rerun-if-changed={mpp}/librockchip_mpp.a");
    let mut glue = cc::Build::new();
    glue.file("src/glue.c").include(format!("{mpp}/include"));
    if std::env::var_os("CARGO_FEATURE_SIMULATED").is_some() {
        glue.file("src/simulated.c").define("GLUUR_SIMULATED", None);
        println!("cargo::rerun-if-changed=src/simulated.c");
    }
    println!("cargo::rerun-if-changed=src/glue.c");
    glue.warnings_into_errors(true).compile("gluur_mpp_glue");
    println!("cargo::rustc-link-search=native={mpp}");
    println!("cargo::rustc-link-lib=static=rockchip_mpp");
}
