class Greeter
  def initialize(greeting)
    @greeting = greeting
  end

  def greet(name)
    raise ArgumentError, "name" if name.nil?
    prefix = @greeting + ", "
    prefix + name + "!"
  end
end
