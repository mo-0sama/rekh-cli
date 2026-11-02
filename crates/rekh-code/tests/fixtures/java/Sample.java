package demo;

public class Greeter {
    private final String greeting;

    public Greeter(String greeting) {
        this.greeting = greeting;
    }

    public String greet(String name) {
        if (name == null) {
            throw new IllegalArgumentException("name");
        }
        String prefix = greeting + ", ";
        return prefix + name + "!";
    }
}
