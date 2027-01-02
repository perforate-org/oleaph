// What a GPU computes, on a processor, so that it can be tested where there is no GPU.
#include <cstddef>
#include <cstdint>
typedef uint64_t u64;
typedef int64_t i64;
typedef uint32_t uint;
typedef float DIGIT; // it holds the same small whole numbers
struct uint2 { uint x, y; uint2(uint x, uint y) : x(x), y(y) {} };
struct int2 { int x, y; int2(int x, int y) : x(x), y(y) {} };
struct uint3 { uint x, y, z; uint3(uint x, uint y, uint z) : x(x), y(y), z(z) {} };
struct int4 { int x, y, z, w; int4() {} int4(int x, int y, int z, int w) : x(x), y(y), z(z), w(w) {} };
struct float4 { float v[4]; float4() {} float4(float f) : v{f, f, f, f} {} };
static inline float4 fma(float4 a, float4 b, float4 c) {
    for (int i = 0; i < 4; i++) c.v[i] += a.v[i] * b.v[i];
    return c;
}
template <class T> static inline float4 load4(const T* p) {
    float4 r;
    for (int i = 0; i < 4; i++) r.v[i] = float(p[i]);
    return r;
}
static inline float4 digits4(const signed char* p) { return load4(p); }
static inline float4 halves4(const DIGIT* p) { return load4(p); }
static inline int whole4(float4 s) { return int(s.v[0] + s.v[1] + s.v[2] + s.v[3]); }
#define char signed char
#define KERNEL static
#define INLINE static inline
#define TABLE static const
#define GLOBAL
#define FIXED const
#define LOCAL
#define UINT2 uint2
#define UINT3 uint3
#define INT2 int2
#define CLZ(x) ((x) ? uint(__builtin_clz(x)) : 32)
#include "steps.h"
#undef char

static void measure(const uint* x, int* e, const uint* p, uint row) {
    uint largest = 0;
    for (uint l = 0; l < LANES; l++) { uint a = lane_largest(x + row * p[0], p[0], l); if (a > largest) largest = a; }
    e[row] = row_exponent(largest);
}
static void norm_factor(const uint* x, u64* factor, const uint* p, uint row) {
    int e;
    measure(x + row * p[0], &e, p, 0);
    uint3 all(0, 0, 0);
    for (uint l = 0; l < LANES; l++) {
        uint3 s = lane_squares(x + row * p[0], p[0], l, e);
        all.x += s.x; all.y += s.y; all.z += s.z;
    }
    factor[row] = norm_of(all, e, p[0]);
}
static void highest(const uint* score, uint* out, const uint* places, const uint* p, uint row) {
    int best = -0x7fffffff;
    for (uint l = 0; l < LANES; l++) { int a = lane_highest(score + row * p[4], seen(places, p, row), l); if (a > best) best = a; }
    out[row] = unordered(best);
}
static void total(const i64* share, const int* ve, i64* sum, int* top, const uint* places, const uint* p, uint row) {
    uint n = seen(places, p, row), from = region(places, p, row);
    uint2 all(0, 0);
    int t = -0x7fffffff;
    for (uint l = 0; l < LANES; l++) {
        uint2 s = lane_total(share + row * p[4], n, l);
        all.x += s.x; all.y += s.y;
        int a = lane_top(ve + from, n, l);
        if (a > t) t = a;
    }
    sum[row] = i64(all.x) + (i64(all.y) << 26);
    top[row] = t;
}
static void choose(const uint* logits, const uint* asked, uint* out, const uint* p, uint row) {
    int2 best(-0x7fffffff, 0x7fffffff);
    for (uint l = 0; l < LANES; l++) {
        int2 a = lane_choice(logits + row * p[0], asked + row * 10, p[0], l);
        if (a.x > best.x || (a.x == best.x && a.y < best.y)) best = a;
    }
    out[row] = uint(best.y);
}
template <uint B>
static void multiply(const signed char* w, const int* we, const DIGIT* x, const int* xe, uint* out, const uint* p, uint group) {
    uint n = p[0], r = group % p[1], t = group / p[1] * B;
    int4 all[B];
    for (uint b = 0; b < B; b++) all[b] = int4(0, 0, 0, 0);
    for (uint l = 0; l < LANES; l++) {
        int4 s[B];
        lane_products<B>(w + r * 3 * n, x + (p[2] + t) * 3 * n, n, l, s);
        for (uint b = 0; b < B; b++) { all[b].x += s[b].x; all[b].y += s[b].y; all[b].z += s[b].z; all[b].w += s[b].w; }
    }
    for (uint b = 0; b < B; b++) out[(p[3] + t + b) * p[1] + r] = product(all[b], we[r] + xe[p[2] + t + b]);
}

/// Does those of a step from `from` up to `to`.
extern "C" void canon_run(uint step, void* const* b, const uint* p, uint from, uint to) {
    typedef uint* U; typedef int* I; typedef u64* D; typedef i64* L; typedef DIGIT* H; typedef signed char* C;
    for (uint i = from; i < to; i++) switch (step) {
        case MEASURE: measure(U(b[0]), I(b[1]), p, i); break;
        case NORM_FACTOR: norm_factor(U(b[0]), D(b[1]), p, i); break;
        case HIGHEST: highest(U(b[0]), U(b[1]), U(b[2]), p, i); break;
        case TOTAL: total(L(b[0]), I(b[1]), L(b[2]), I(b[3]), U(b[4]), p, i); break;
        case CHOOSE: choose(U(b[0]), U(b[1]), U(b[2]), p, i); break;
        case MULTIPLY_1: multiply<1>(C(b[0]), I(b[1]), H(b[2]), I(b[3]), U(b[4]), p, i); break;
        case MULTIPLY_2: multiply<2>(C(b[0]), I(b[1]), H(b[2]), I(b[3]), U(b[4]), p, i); break;
        case MULTIPLY_4: multiply<4>(C(b[0]), I(b[1]), H(b[2]), I(b[3]), U(b[4]), p, i); break;
        default: alone(step, b, p, i);
    }
}
/// The operations on binary64, to compare them with the processor's own.
extern "C" u64 canon_op(uint op, u64 a, u64 b) {
    switch (op) {
        case 0: return d_add(a, b);
        case 1: return d_mul(a, b);
        case 2: return d_div(a, b);
        case 3: return d_sqrt(a);
        case 4: return f_from_double(a);
        case 5: return d_from_float(uint(a));
        case 6: return d_from_long(i64(a));
        case 7: return u64(d_round(a));
        default: return d_exp2(a);
    }
}
