use std::path::Path;

fn main() {
    slint_build::compile("ui/main.slint").unwrap();

    // The UI of tests/shell_surface_item.rs. compile() would have slint::include_modules!()
    // include this instead of the above, so the output goes to a file that the test includes by
    // name. A build script does not know whether tests are built: this happens in every build.
    let source = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("tests/shell_surface_item.slint");
    let output = Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("shell_surface_item.rs");
    let dependencies = slint_build::compile_with_output_path(source, output, Default::default()).unwrap();
    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}
