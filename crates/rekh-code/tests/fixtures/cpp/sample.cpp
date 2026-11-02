#include <stdexcept>
#include <string>

namespace demo {

class Greeter {
public:
    explicit Greeter(std::string greeting) : greeting_(greeting) {}

    std::string greet(const std::string &name) const {
        if (name.empty()) {
            throw std::invalid_argument("name");
        }
        std::string prefix = greeting_ + ", ";
        return prefix + name + "!";
    }

private:
    std::string greeting_;
};

}  // namespace demo
