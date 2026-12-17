extern void consume(int);
int test(int x) {
    consume(x);
    if (x) {
        int first = x + 1;
        consume(first);
    } else {
        int second = x + 2;
        consume(second);
    }
    return x;
}

void consume(int x) { (void)x; }
