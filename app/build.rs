fn main() {
    lbf_build::Resources {
        product: "LBF Shot",
        description: "LBF Shot — screenshots with annotation, pinning and OCR",
        icon: Some("res/app.ico"),
        manifest: true,
    }
    .compile();
}
