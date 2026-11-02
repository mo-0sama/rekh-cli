package demo

type Greeter struct {
    greeting string
}

func (g *Greeter) Greet(name string) string {
    return g.greeting + ", " + name + "!"
}

func New(greeting string) *Greeter {
    return &Greeter{greeting: greeting}
}
