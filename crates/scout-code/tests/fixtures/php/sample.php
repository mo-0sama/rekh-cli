<?php

class Greeter {
    private string $greeting;

    public function __construct(string $greeting) {
        $this->greeting = $greeting;
    }

    public function greet(string $name): string {
        if ($name === '') {
            throw new InvalidArgumentException('name');
        }
        $prefix = $this->greeting . ', ';
        return $prefix . $name . '!';
    }
}
