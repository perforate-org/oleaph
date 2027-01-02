// What an NVIDIA GPU computes. The arithmetic on single numbers is that of `steps.h`; here are the
// steps that a warp of 32 threads shares, and how all of them are started.
#include <cuda_runtime.h>
#include <mma.h>
#include <cstdint>
#include <cstring>

typedef unsigned long long u64;
typedef long long i64;
typedef unsigned int uint;
typedef signed char DIGIT;

#define OWN_PRODUCTS
/// The digits of 16 rows and 16 numbers lie together, as the instructions for matrices read them,
/// and the three planes of these follow each other.
#define DIGIT_AT(row, plane, c, n) \
    (size_t((row) / 16) * 48 * (n) + (c) / 16 * 768 + (plane) * 256 + (row) % 16 * 16 + (c) % 16)
#define INLINE static __forceinline__ __device__

// This GPU's own binary64. IEEE 754 fixes the result of each of these operations, and `--fmad=false`
// keeps the compiler from joining two of them.
#define NATIVE_DOUBLE \
    INLINE double D_(u64 a) { return __longlong_as_double(i64(a)); } \
    INLINE u64 B_(double a) { return u64(__double_as_longlong(a)); } \
    INLINE u64 d_mul(u64 a, u64 b) { return B_(D_(a) * D_(b)); } \
    INLINE u64 d_add(u64 a, u64 b) { return B_(D_(a) + D_(b)); } \
    INLINE u64 d_div(u64 a, u64 b) { return B_(__ddiv_rn(D_(a), D_(b))); } \
    INLINE u64 d_sqrt(u64 a) { return B_(__dsqrt_rn(D_(a))); } \
    INLINE u64 d_from_long(i64 s) { return B_(__ll2double_rn(s)); } \
    INLINE i64 d_round(u64 a) { return __double2ll_rn(D_(a)); } \
    INLINE u64 d_from_float(uint f) { return B_(double(__uint_as_float(f))); } \
    INLINE uint f_from_double(u64 a) { return __float_as_uint(__double2float_rn(D_(a))); }

#define KERNEL INLINE
#define TABLE static __constant__ const
#define GLOBAL
#define FIXED const
#define LOCAL
#define UINT2 make_uint2
#define UINT3 make_uint3
#define INT2 make_int2
#define CLZ __clz
#include "steps.h"

// ---- what a warp puts together

#define WARP(name, type, join) \
    INLINE type name(type x) { \
        for (int d = 16; d > 0; d >>= 1) { type y = __shfl_xor_sync(~0u, x, d); x = join; } \
        return x; \
    }
WARP(warp_sum, uint, x + y)
WARP(warp_max, int, x > y ? x : y)
WARP(warp_max, uint, x > y ? x : y)

/// Does a row of a step that a warp shares.
INLINE void shared_row(uint step, void* const* b, const uint* p, uint row, uint lane) {
    typedef uint* U; typedef int* I; typedef u64* D; typedef i64* L;
    if (step == MEASURE) {
        uint m = warp_max(lane_largest(U(b[0]) + row * p[0], p[0], lane));
        if (lane == 0) (I(b[1]))[row] = row_exponent(m);
    } else if (step == NORM_FACTOR) {
        const uint* from = U(b[0]) + row * p[0];
        int e = row_exponent(warp_max(lane_largest(from, p[0], lane)));
        uint3 s = lane_squares(from, p[0], lane, e);
        s.x = warp_sum(s.x); s.y = warp_sum(s.y); s.z = warp_sum(s.z);
        if (lane == 0) (D(b[1]))[row] = norm_of(s, e, p[0]);
    } else if (step == CHOOSE) {
        int2 mine = lane_choice(U(b[0]) + row * p[0], U(b[1]) + row * 10, p[0], lane);
        int best = warp_max(mine.x);
        int token = -warp_max(mine.x == best ? -mine.y : -0x7fffffff);
        if (lane == 0) (U(b[2]))[row] = uint(token);
    } else if (step == HIGHEST) {
        int m = warp_max(lane_highest(U(b[0]) + row * p[4], seen(U(b[2]), p, row), lane));
        if (lane == 0) (U(b[1]))[row] = unordered(m);
    } else if (step == TOTAL) {
        uint n = seen(U(b[4]), p, row), from = region(U(b[4]), p, row);
        uint2 s = lane_total(L(b[0]) + row * p[4], n, lane);
        s.x = warp_sum(s.x); s.y = warp_sum(s.y);
        int t = warp_max(lane_top(I(b[1]) + from, n, lane));
        if (lane == 0) { (L(b[2]))[row] = i64(s.x) + (i64(s.y) << 26); (I(b[3]))[row] = t; }
    }
}
/// The same for a wide row and all warps of a block, each of which has a part of it.
INLINE void wide_row(uint step, void* const* b, const uint* p, uint row, u64* of) {
    typedef uint* U; typedef int* I; typedef u64* D;
    uint warp = threadIdx.x / 32, lane = threadIdx.x % 32, warps = blockDim.x / 32;
    uint n = p[0] / warps;
    const uint* from = U(b[0]) + row * p[0] + warp * n;
    uint m = warp_max(lane_largest(from, n, lane));
    if (lane == 0) of[warp] = m;
    __syncthreads();
    m = 0;
    for (uint w = 0; w < warps; w++) m = of[w] > m ? uint(of[w]) : m;
    __syncthreads();
    int e = row_exponent(m);
    if (step == MEASURE) { if (threadIdx.x == 0) (I(b[1]))[row] = e; return; }
    uint3 s = lane_squares(from, n, lane, e);
    s.x = warp_sum(s.x); s.y = warp_sum(s.y); s.z = warp_sum(s.z);
    if (lane == 0) of[warp] = u64(s.x) + (u64(s.y) << 24) + (u64(s.z) << 48);
    __syncthreads();
    if (threadIdx.x != 0) return;
    u64 all = 0;
    for (uint w = 0; w < warps; w++) all += of[w];
    s.x = all & 0xffffff; s.y = (all >> 24) & 0xffffff; s.z = all >> 48;
    (D(b[1]))[row] = norm_of(s, e, p[0]);
}

struct Args { void* b[6]; uint p[8]; uint count; };

template <uint STEP> __global__ void apart(Args a) {
    uint i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i < a.count) alone(STEP, a.b, a.p, i);
}
template <uint STEP> __global__ void lanes(Args a) {
    uint i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i / 32 < a.count) shared_row(STEP, a.b, a.p, i / 32, i % 32);
}

// ---- matrices. The products of a place add up to 2^15 at most: the sums of a row of fewer than
// 2^16 numbers stay below 2^31.

// Eight warps share 16 rows, an eighth of their numbers each: a short matrix would else leave most
// of the GPU without work. Rows have a multiple of 128 numbers.
#define WARPS 8
#define SHARE(n) ((n) / WARPS)

/// A few tokens. A thread has four of 16 neighbouring numbers, of two rows.
/// p: numbers in a row, rows, first token of the input, of the output.
template <uint B> __global__ void products(Args a) {
    __shared__ int4 part[WARPS][16][B];
    uint warp = threadIdx.x / 32, lane = threadIdx.x % 32;
    uint n = a.p[0], rows = a.p[1], r = blockIdx.x % (rows / 16) * 16, t = blockIdx.x / (rows / 16) * B;
    uint token = a.p[2] + t, from = warp * SHARE(n);
    const DIGIT* w = (const DIGIT*)a.b[0] + DIGIT_AT(r, 0, from, n) + lane / 4 * 16 + lane % 4 * 4;
    const DIGIT* x = (const DIGIT*)a.b[2] + DIGIT_AT(token, 0, from, n) + lane % 4 * 4;
    int4 s[2][B];
    for (uint h = 0; h < 2; h++) for (uint b = 0; b < B; b++) s[h][b] = make_int4(0, 0, 0, 0);
    for (uint k = 0; k < SHARE(n); k += 16, w += 768, x += 768) {
        uint xs[B][3];
        for (uint b = 0; b < B; b++) for (uint j = 0; j < 3; j++) xs[b][j] = *(const uint*)(x + b * 16 + j * 256);
        for (uint h = 0; h < 2; h++) {
            const DIGIT* of = w + h * 128;
            uint wa = *(const uint*)of, wc = *(const uint*)(of + 256), wd = *(const uint*)(of + 512);
            for (uint b = 0; b < B; b++) {
                for (int c = 0; c < 4; c++) {
                    int up = 24 - 8 * c;
                    int A = int(wa << up) >> 24, C = int(wc << up) >> 24, D = int(wd << up) >> 24;
                    int u = int(xs[b][0] << up) >> 24, v = int(xs[b][1] << up) >> 24, z = int(xs[b][2] << up) >> 24;
                    s[h][b].x += A * u;
                    s[h][b].y += C * u + A * v;
                    s[h][b].z += D * u + C * v + A * z;
                    s[h][b].w += D * v + C * z;
                }
            }
        }
    }
#define FOUR(x) x += __shfl_xor_sync(~0u, x, 1); x += __shfl_xor_sync(~0u, x, 2);
    for (uint h = 0; h < 2; h++) for (uint b = 0; b < B; b++) {
        int4 all = s[h][b];
        FOUR(all.x) FOUR(all.y) FOUR(all.z) FOUR(all.w)
        if (lane % 4 == 0) part[warp][lane / 4 + h * 8][b] = all;
    }
    __syncthreads();
    const int* we = (const int*)a.b[1];
    const int* xe = (const int*)a.b[3];
    uint i = threadIdx.x / 16, b = threadIdx.x % 16;
    if (b >= B) return;
    int4 all = make_int4(0, 0, 0, 0);
    for (uint p = 0; p < WARPS; p++) {
        int4 one = part[p][i][b];
        all.x += one.x; all.y += one.y; all.z += one.z; all.w += one.w;
    }
    ((uint*)a.b[4])[size_t(a.p[3] + t + b) * rows + r + i] = product(all, we[r + i] + xe[token + b]);
}

/// 16 TOKENS WIDE tokens and 16 ROWS rows, with the instructions that multiply matrices of bytes.
/// Of a block, a warp has 16 rows, 16 TOKENS tokens and one of PARTS parts of their numbers: what
/// several warps read comes once from afar.
template <uint ROWS, uint WIDE, uint TOKENS, uint PARTS> __global__ void tiles(Args a) {
    using namespace nvcuda::wmma;
    typedef fragment<matrix_a, 16, 16, 16, signed char, row_major> FA;
    typedef fragment<matrix_b, 16, 16, 16, signed char, col_major> FB;
    typedef fragment<accumulator, 16, 16, 16, int> FC;
    __shared__ int all[ROWS * WIDE * PARTS][256];
    const uint warp = threadIdx.x / 32, n = a.p[0], rows = a.p[1], share = n / PARTS;
    const uint part = warp % PARTS, tile = warp / PARTS, blocks = rows / (16 * ROWS);
    const uint r = blockIdx.x % blocks * 16 * ROWS + tile % ROWS * 16;
    const uint t = (blockIdx.x / blocks * WIDE + tile / ROWS) * 16 * TOKENS;
    const DIGIT* w = (const DIGIT*)a.b[0] + DIGIT_AT(r, 0, part * share, n);
    const DIGIT* x = (const DIGIT*)a.b[2] + DIGIT_AT(a.p[2] + t, 0, part * share, n);
    FC s[TOKENS][4];
    for (uint b = 0; b < TOKENS; b++) for (uint j = 0; j < 4; j++) fill_fragment(s[b][j], 0);
    for (uint k = 0; k < share; k += 16, w += 768, x += 768) {
        FA A, C, D;
        load_matrix_sync(A, w, 16);
        load_matrix_sync(C, w + 256, 16);
        load_matrix_sync(D, w + 512, 16);
        for (uint b = 0; b < TOKENS; b++) {
            const DIGIT* at = x + size_t(b) * 48 * n;
            FB u, v, z;
            load_matrix_sync(u, at, 16);
            load_matrix_sync(v, at + 256, 16);
            load_matrix_sync(z, at + 512, 16);
            mma_sync(s[b][0], A, u, s[b][0]);
            mma_sync(s[b][1], C, u, s[b][1]);
            mma_sync(s[b][1], A, v, s[b][1]);
            mma_sync(s[b][2], D, u, s[b][2]);
            mma_sync(s[b][2], C, v, s[b][2]);
            mma_sync(s[b][2], A, z, s[b][2]);
            mma_sync(s[b][3], D, v, s[b][3]);
            mma_sync(s[b][3], C, z, s[b][3]);
        }
    }
    const int* we = (const int*)a.b[1];
    const int* xe = (const int*)a.b[3];
    // The warps of a tile share its 256 sums.
    const uint first = part * 32 + threadIdx.x % 32, step = PARTS * 32;
    constexpr uint mine = 8 / PARTS;
    for (uint b = 0; b < TOKENS; b++) {
        int sum[mine][4];
        for (uint j = 0; j < 4; j++) {
            store_matrix_sync(all[warp], s[b][j], 16, mem_row_major);
            __syncthreads();
            for (uint m = 0; m < mine; m++) {
                sum[m][j] = 0;
                for (uint p = 0; p < PARTS; p++) sum[m][j] += all[tile * PARTS + p][first + m * step];
            }
            __syncthreads();
        }
        for (uint m = 0; m < mine; m++) {
            uint c = first + m * step, row = r + c / 16, token = t + b * 16 + c % 16;
            int4 one = make_int4(sum[m][0], sum[m][1], sum[m][2], sum[m][3]);
            ((uint*)a.b[4])[size_t(a.p[3] + token) * rows + row] = product(one, we[row] + xe[a.p[2] + token]);
        }
    }
}

// ---- several steps in one start

/// Steps that each work on the same rows, and need of the steps before only what those made of
/// the same row.
struct Chain { uint steps, units; uint ids[6]; Args a[6]; };

/// A block has a row. What a row's 32 lanes do is for the first warp.
__global__ void chain(Chain c) {
    __shared__ u64 of[16];
    uint unit = blockIdx.x;
    for (uint s = 0; s < c.steps; s++) {
        const Args& a = c.a[s];
        uint each = a.count / c.units;
#define EACH(STEP) \
    case STEP: \
        for (uint i = threadIdx.x; i < each; i += blockDim.x) alone(STEP, a.b, a.p, unit * each + i); \
        break;
#define ROW(STEP) case STEP: if (threadIdx.x < 32) shared_row(STEP, a.b, a.p, unit, threadIdx.x); break;
        switch (c.ids[s]) {
            EACH(SPLIT) EACH(WHOLE) EACH(KEEP) EACH(KEEP_EXPONENT) EACH(NORM_APPLY) EACH(TURN)
            EACH(SCORE) EACH(SHARE) EACH(WEIGH) EACH(GATHER) EACH(ADD) EACH(GATE)
            case MEASURE: case NORM_FACTOR: wide_row(c.ids[s], a.b, a.p, unit, of); break;
            ROW(HIGHEST) ROW(TOTAL)
        }
        __syncthreads();
    }
}

// ---- for the host. Each gives 0 or what went wrong, as `nvidia_problem` says it.

extern "C" {
const char* nvidia_problem(int error) { return cudaGetErrorString(cudaError_t(error)); }
/// How many GPUs there are.
int nvidia_count(int* count) { return cudaGetDeviceCount(count); }
int nvidia_room(size_t bytes, void** at) {
    cudaError_t e = cudaMalloc(at, bytes);
    return e != cudaSuccess ? e : cudaMemset(*at, 0, bytes);
}
void nvidia_free(void* at) { cudaFree(at); }
int nvidia_write(void* to, const void* from, size_t bytes) { return cudaMemcpy(to, from, bytes, cudaMemcpyHostToDevice); }
/// Waits for the steps before it, as the next does.
int nvidia_read(void* to, const void* from, size_t bytes) { return cudaMemcpy(to, from, bytes, cudaMemcpyDeviceToHost); }
int nvidia_finish() { return cudaDeviceSynchronize(); }
/// Starts a step. `b`: six addresses; `p`: eight numbers.
int nvidia_run(uint step, void* const* b, const uint* p, uint count) {
    Args a;
    memcpy(a.b, b, sizeof a.b);
    memcpy(a.p, p, sizeof a.p);
    a.count = count;
    uint few = (count + 255) / 256, warps = (count + 3) / 4, tiled = count / 16;
#define ALONE(STEP) case STEP: apart<STEP><<<few, 256>>>(a); break;
#define LANED(STEP) case STEP: lanes<STEP><<<warps, 128>>>(a); break;
#define TILES(STEP, R, W, T, P) \
    case STEP: tiles<R, W, T, P><<<count / (16 * (R)), 32 * (R) * (W) * (P)>>>(a); break;
    switch (step) {
        ALONE(SPLIT) ALONE(WHOLE) ALONE(KEEP) ALONE(KEEP_EXPONENT) ALONE(NORM_APPLY) ALONE(TURN)
        ALONE(SCORE) ALONE(SHARE) ALONE(WEIGH) ALONE(GATHER) ALONE(ADD) ALONE(GATE) ALONE(PICK)
        ALONE(LEAVES)
        LANED(MEASURE) LANED(CHOOSE) LANED(NORM_FACTOR) LANED(HIGHEST) LANED(TOTAL)
        case MULTIPLY_1: products<1><<<tiled, 32 * WARPS>>>(a); break;
        case MULTIPLY_2: products<2><<<tiled, 32 * WARPS>>>(a); break;
        case MULTIPLY_4: products<4><<<tiled, 32 * WARPS>>>(a); break;
        TILES(MULTIPLY_16, 1, 1, 1, 8) TILES(MULTIPLY_32, 1, 1, 2, 8) TILES(MULTIPLY_64, 1, 1, 4, 8)
        TILES(MULTIPLY_128, 1, 4, 2, 2)
        default: return cudaErrorInvalidValue;
    }
    return cudaGetLastError();
}
/// Starts several steps, at most six, on the same `units` rows: for each its number, six addresses,
/// eight numbers and its count. `most`: what the step that has the most to do has for a row.
int nvidia_chain(uint steps, uint units, uint most, const uint* ids, void* const* b, const uint* p, const uint* counts) {
    Chain c;
    c.steps = steps;
    c.units = units;
    for (uint s = 0; s < steps; s++) {
        c.ids[s] = ids[s];
        memcpy(c.a[s].b, b + s * 6, sizeof c.a[s].b);
        memcpy(c.a[s].p, p + s * 8, sizeof c.a[s].p);
        c.a[s].count = counts[s];
    }
    uint warps = most <= 256 ? 1 : most <= 1024 ? 4 : 16;
    chain<<<units, 32 * warps>>>(c);
    return cudaGetLastError();
}
}
