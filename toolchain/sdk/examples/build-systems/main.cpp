#include "answer.h"
#include <iostream>
#include <stdexcept>
#include <thread>

int main() {
    int value = 0;
    std::thread worker([&] { value = answer(); });
    worker.join();
    try {
        throw std::runtime_error("build-system exception");
    } catch (const std::exception& error) {
        std::cout << "build-cxx: " << error.what() << "; two-file library = " << value
                  << " -> " << (value == 42 ? "OK" : "FAIL") << std::endl;
    }
    return value == 42 ? 0 : 1;
}
