// What an Apple GPU computes. The arithmetic is that of `steps.h`; here are the steps whose rows are
// shared by 32 threads that run as one.
#include <metal_stdlib>
using namespace metal;

typedef ulong u64;
typedef long i64;
typedef half DIGIT; // it holds the same small whole numbers, and becomes binary32 at no cost

#define KERNEL kernel
#define INLINE static inline
#define TABLE constant
#define GLOBAL device
#define FIXED constant
#define LOCAL thread
#define UINT2 uint2
#define UINT3 uint3
#define INT2 int2
#define CLZ clz

static inline float4 digits4(device const char* p) { return float4(*(device const char4*)p); }
static inline float4 halves4(device const half* p) { return float4(*(device const half4*)p); }
static inline int whole4(float4 s) { return int(s.x + s.y + s.z + s.w); }

#include "steps.h"

#define LANED uint i [[thread_position_in_grid]], uint lane [[thread_index_in_simdgroup]]

/// For each row its exponent. p: numbers in a row.
kernel void measure(device const uint* x [[buffer(0)]], device int* e [[buffer(1)]],
                    constant uint* p [[buffer(7)]], LANED) {
    uint row = i / LANES, largest = simd_max(lane_largest(x + row * p[0], p[0], lane));
    if (lane == 0) e[row] = row_exponent(largest);
}
/// p: numbers in a row.
kernel void norm_factor(device const uint* x [[buffer(0)]], device u64* factor [[buffer(1)]],
                        constant uint* p [[buffer(7)]], LANED) {
    uint row = i / LANES;
    device const uint* from = x + row * p[0];
    int e = row_exponent(simd_max(lane_largest(from, p[0], lane)));
    uint3 sums = simd_sum(lane_squares(from, p[0], lane, e));
    if (lane == 0) factor[row] = norm_of(sums, e, p[0]);
}
kernel void highest(device const uint* score [[buffer(0)]], device uint* out [[buffer(1)]],
                    device const uint* places [[buffer(2)]], constant uint* p [[buffer(7)]], LANED) {
    uint row = i / LANES;
    int best = simd_max(lane_highest(score + row * p[4], seen(places, p, row), lane));
    if (lane == 0) out[row] = unordered(best);
}
kernel void total(device const i64* share [[buffer(0)]], device const int* ve [[buffer(1)]],
                  device i64* sum [[buffer(2)]], device int* top [[buffer(3)]],
                  device const uint* places [[buffer(4)]], constant uint* p [[buffer(7)]], LANED) {
    uint row = i / LANES, n = seen(places, p, row), from = region(places, p, row);
    uint2 s = simd_sum(lane_total(share + row * p[4], n, lane));
    int t = simd_max(lane_top(ve + from, n, lane));
    if (lane == 0) { sum[row] = i64(s.x) + (i64(s.y) << 26); top[row] = t; }
}
/// The token that each row of logits gives. p: tokens there are.
kernel void choose(device const uint* logits [[buffer(0)]], device const uint* asked [[buffer(1)]],
                   device uint* out [[buffer(2)]], constant uint* p [[buffer(7)]], LANED) {
    uint row = i / LANES;
    int2 mine = lane_choice(logits + row * p[0], asked + row * 10, p[0], lane);
    int best = simd_max(mine.x);
    int token = simd_min(mine.x == best ? mine.y : 0x7fffffff);
    if (lane == 0) out[row] = uint(token);
}
/// `B` tokens at once. p: numbers in a row, rows, first token of the input, of the output.
template <uint B>
kernel void multiply(device const char* w [[buffer(0)]], device const int* we [[buffer(1)]],
                     device const half* x [[buffer(2)]], device const int* xe [[buffer(3)]],
                     device uint* out [[buffer(4)]], constant uint* p [[buffer(7)]], LANED) {
    uint n = p[0], group = i / LANES, r = group % p[1], t = group / p[1] * B;
    int4 s[B];
    lane_products<B>(w + size_t(r) * 3 * n, x + size_t(p[2] + t) * 3 * n, n, lane, s);
    for (uint b = 0; b < B; b++) {
        int4 all = simd_sum(s[b]);
        if (lane == 0) out[size_t(p[3] + t + b) * p[1] + r] = product(all, we[r] + xe[p[2] + t + b]);
    }
}
template [[host_name("multiply1")]] kernel decltype(multiply<1>) multiply<1>;
template [[host_name("multiply2")]] kernel decltype(multiply<2>) multiply<2>;
template [[host_name("multiply4")]] kernel decltype(multiply<4>) multiply<4>;
