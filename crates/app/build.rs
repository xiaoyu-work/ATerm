fn main() {
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("../../assets/icons/icon.ico")
        .compile()
        .expect("the icon is part of the program");
}
