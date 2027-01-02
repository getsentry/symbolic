#include <stdio.h>
#include <emscripten.h>

EMSCRIPTEN_KEEPALIVE
int divide(int a, int b) {
  return a / b;
}

EMSCRIPTEN_KEEPALIVE
int compute(int x) {
  int total = 0;
  for (int i = 0; i < x; i++) {
    total += divide(x, i + 1);
  }
  return total;
}

int main(void) {
  printf("%d\n", compute(10));
  return 0;
}
