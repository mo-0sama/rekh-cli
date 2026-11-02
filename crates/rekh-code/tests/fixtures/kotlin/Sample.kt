package demo

class Greeter(private val greeting: String) {
    fun greet(name: String?): String {
        if (name == null) {
            throw IllegalArgumentException("name")
        }
        val prefix = greeting + ", "
        return prefix + name + "!"
    }
}
