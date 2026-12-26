//! The agent as a console program. Windows gives a program either windows or a
//! console, and `@` needs the console.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    aterm::run(aterm::Host::default())
}
