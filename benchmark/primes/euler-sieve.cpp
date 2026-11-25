// 欧拉筛（linear sieve）对照实现 —— 与 benchmark/primes/euler-sieve.henosis 同算法同语义。
//
//   每个合数只被它的最小质因子筛掉一次：
//     for i in 2..n:
//         if not composite[i]: primes[count++] = i
//         for j = 0; primes[j] * i <= n; j++:
//             composite[primes[j] * i] = true
//             if i % primes[j] == 0: break
//
// 注意：这是欧拉筛，不是埃氏筛 —— 两者结果相同但内层循环次数不同，不可混用。
//
// 两个数组的元素类型都用 long long（8 字节），与 Henosis C/LLVM 后端的 hi_int 逐字节对齐：
// 这样理论数组字节数 = 2 × capacity × 8，两边的内存占用才可对照。
//
// 输出（供 run-bench.ps1 解析，字段名与 .henosis 版逐字对齐）：
//   n= / capacity= / count= / checksum= / last5=
//   repeats= / window_ms= / net_ns=
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <vector>

using i64 = long long;

static i64 g_count = 0;
static i64 g_checksum = 0;
static i64 g_l5a = 0, g_l5b = 0, g_l5c = 0, g_l5d = 0, g_l5e = 0;

static void sieve(i64 n, i64 capacity) {
    // 两个数组的初始化方式刻意对齐 Henosis 后端，否则内存与耗时都不可比：
    //   primes      <- hi_list_zeroed()：calloc，零页惰性提交；写入前必然先读不到，
    //                  所以这里用 malloc（不预填），页的首次触碰只发生在真正写入的位置。
    //                  若改用 std::vector<i64>(cap, 0)，会无谓地把 8*cap 字节全部触碰一遍，
    //                  n=1e7 时凭空多出 80 MB 的首次缺页开销。
    //   composite   <- hi_list_filled()：malloc + 逐元素填充，会触碰整块内存，
    //                  所以这里保持 std::vector<i64>(cap, 0)。
    //   primes      <- hi_list_zeroed()：calloc → 零页惰性提交（写入前不会无谓触碰整块）
    //   composite   <- hi_list_filled()：malloc + 逐元素填充 → 触碰整块
    i64 *primes = (i64 *)std::calloc((size_t)capacity, sizeof(i64));
    i64 *composite = (i64 *)std::malloc(sizeof(i64) * (size_t)capacity);
    if (!primes || !composite) {
        std::fprintf(stderr, "内存分配失败\n");
        std::exit(1);
    }
    for (i64 k = 0; k < capacity; ++k) composite[(size_t)k] = 0;
    i64 count = 0;
    for (i64 i = 2; i <= n; ++i) {
        if (!composite[(size_t)i]) {
            primes[(size_t)count] = i;
            count += 1;
        }
        for (i64 j = 0; j < count && primes[(size_t)j] * i <= n; ++j) {
            composite[(size_t)(primes[(size_t)j] * i)] = 1;
            if (i % primes[(size_t)j] == 0) break;
        }
    }
    i64 sum = 0;
    for (i64 k = 0; k < count; ++k) sum += primes[(size_t)k];
    g_count = count;
    g_checksum = sum;
    g_l5a = primes[(size_t)(count - 5)];
    g_l5b = primes[(size_t)(count - 4)];
    g_l5c = primes[(size_t)(count - 3)];
    g_l5d = primes[(size_t)(count - 2)];
    g_l5e = primes[(size_t)(count - 1)];
}

static i64 now_ns() {
    return (i64)std::chrono::duration_cast<std::chrono::nanoseconds>(
        std::chrono::steady_clock::now().time_since_epoch()).count();
}

static void report(i64 n, i64 capacity) {
    std::printf("n=%lld\n", (long long)n);
    std::printf("capacity=%lld\n", (long long)capacity);
    std::printf("count=%lld\n", (long long)g_count);
    std::printf("checksum=%lld\n", (long long)g_checksum);
    std::printf("last5=%lld,%lld,%lld,%lld,%lld\n", (long long)g_l5a, (long long)g_l5b,
                (long long)g_l5c, (long long)g_l5d, (long long)g_l5e);
}

int main(int argc, char **argv) {
    i64 n = (argc > 1) ? std::atoll(argv[1]) : 1000;
    i64 capacity = (argc > 2) ? std::atoll(argv[2]) : (n + 10);
    i64 target_ms = (argc > 3) ? std::atoll(argv[3]) : 500;
    if (capacity <= n) {
        std::printf("ASSERT_FAILED capacity_le_n\n");
    }
    if (target_ms <= 0) {
        i64 t0 = now_ns();
        sieve(n, capacity);
        i64 t1 = now_ns();
        if (g_count >= capacity) std::printf("ASSERT_FAILED count_ge_capacity\n");
        if (g_count < 5) std::printf("ASSERT_FAILED count_lt_5\n");
        report(n, capacity);
        std::printf("repeats=1\n");
        std::printf("window_ms=%lld\n", (long long)((t1 - t0) / 1000000));
        std::printf("net_ns=%lld\n", (long long)(t1 - t0));
        return 0;
    }
    sieve(n, capacity);
    report(n, capacity);
    i64 r = 1;
    i64 window_ns = 0;
    int guard = 0;
    while (guard < 24) {
        i64 t0 = now_ns();
        for (i64 k = 0; k < r; ++k) sieve(n, capacity);
        i64 t1 = now_ns();
        window_ns = t1 - t0;
        if (window_ns >= target_ms * 1000000LL) break;
        r *= 4;
        guard += 1;
    }
    std::printf("repeats=%lld\n", (long long)r);
    std::printf("window_ms=%lld\n", (long long)(window_ns / 1000000));
    std::printf("net_ns=%lld\n", (long long)(window_ns / r));
    return 0;
}
