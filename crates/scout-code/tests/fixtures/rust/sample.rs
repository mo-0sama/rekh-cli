/// Sample documentation
pub struct Greeter {
    greeting: String,
}

impl Greeter {
    pub fn new(greeting: &str) -> Self {
        Self {
            greeting: greeting.to_string(),
        }
    }

    pub fn greet(&self, name: &str) -> String {
        format!("{}, {}!", self.greeting, name)
    }
}

pub fn standalone() {
    let g = Greeter::new("Hello");
    println!("{}", g.greet("World"));
}
