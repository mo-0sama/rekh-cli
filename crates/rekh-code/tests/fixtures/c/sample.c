#include <stdio.h>
#include <string.h>

typedef struct {
    const char *greeting;
} Greeter;

int checked_len(const char *name) {
    if (name == NULL) {
        return -1;
    }
    int len = strlen(name);
    int total = len + 1;
    return total;
}
