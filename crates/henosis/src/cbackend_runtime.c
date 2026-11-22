#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

/* Windows 上 stdout 默认是文本模式，会把 \n 写成 \r\n，与解释器输出不一致。 */
static void hi_init(void) {
#ifdef _WIN32
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
#endif
}

typedef long long hi_int;
typedef double hi_float;

static void hi_print_int(hi_int v) { printf("%lld", v); }

static void hi_print_float(hi_float v) {
    if (fabs(v) < 1e15 && v == (hi_float)(hi_int)v) {
        printf("%.1f", v);
    } else {
        printf("%g", v);
    }
}

static void hi_print_str(const char *s) { fputs(s, stdout); }
static void hi_print_bool(int v) { fputs(v ? "true" : "false", stdout); }
static void hi_nl(void) { fputc('\n', stdout); }

static void hi_check_div(hi_int b) {
    if (b == 0) {
        fputs("运行时错误: 除零\n", stderr);
        exit(1);
    }
}
