// What a GPU computes, without a floating-point instruction that ever rounds: numbers that are
// floats elsewhere are here their bits, `uint` for binary32 and `u64` for binary64, and are computed
// with integers. Where a GPU has binary64 of its own, `NATIVE_DOUBLE` has the operations, whose
// results IEEE 754 fixes. Matrices alone use binary32 on some GPUs, as a fast way to add small whole
// numbers: every sum of any of the products stays below 2^24, so each order of adding, and each
// freedom that a compiler takes with floats, gives the same exact number.
//
// It is written in what Metal's language, CUDA and C++ have in common. Whoever includes it defines:
//   KERNEL            what comes before a step
//   INLINE            what comes before any other function
//   TABLE             what comes before a table of numbers
//   GLOBAL, FIXED, LOCAL   where a pointer points: to a buffer, to the numbers that a step is
//                     given, to what is a thread's own
//   DIGIT             the type of a digit of an input
//   UINT2, UINT3, INT2   make vectors
//   CLZ               the zeros before the first one of 32 bits

/// What can be asked for, in the order of `Step` in `step.rs`.
enum Step {
    MEASURE, SPLIT, WHOLE, KEEP, KEEP_EXPONENT, NORM_FACTOR, NORM_APPLY, TURN, SCORE, HIGHEST, SHARE,
    TOTAL, WEIGH, GATHER, ADD, GATE, PICK, CHOOSE, LEAVES, MULTIPLY_1, MULTIPLY_2, MULTIPLY_4,
    MULTIPLY_16, MULTIPLY_32, MULTIPLY_64, MULTIPLY_128
};

// ---- binary64 in integers: round to nearest, ties to even. No infinities, NaNs or subnormals.

INLINE uint leading_zeros(u64 x) {
    uint hi = uint(x >> 32);
    return hi != 0 ? CLZ(hi) : 32 + CLZ(uint(x));
}
TABLE u64 SIGN = 0x8000000000000000ul;
TABLE u64 ONE = 0x3ff0000000000000ul;
TABLE u64 HALF = 0x3fe0000000000000ul;
TABLE u64 FRACTION = 0x000ffffffffffffful;

INLINE int exponent_of(u64 a) { return int((a >> 52) & 0x7ff); }
INLINE u64 mantissa_of(u64 a) { return (a & FRACTION) | (1ul << 52); }

/// `m * 2^-n`, rounded; `n >= 0`.
INLINE u64 shift_round(u64 m, uint n) {
    if (n == 0) return m;
    if (n > 63) return 0;
    u64 q = m >> n, rest = m << (64 - n);
    return q + ((rest > SIGN || (rest == SIGN && (q & 1))) ? 1 : 0);
}
/// Right shift that keeps in the last bit whether anything was lost.
INLINE u64 shift_sticky(u64 m, uint n) {
    if (n == 0) return m;
    if (n > 63) return m != 0 ? 1 : 0;
    return (m >> n) | ((m << (64 - n)) != 0 ? 1 : 0);
}
/// A 53-bit number with `extra` more bits below, whose exponent field would be `e`.
INLINE u64 pack(u64 sign, int e, u64 m, uint extra) {
    m = shift_round(m, extra);
    return e <= 0 ? sign : sign | ((u64(e - 1) << 52) + m);
}
#ifdef NATIVE_DOUBLE
NATIVE_DOUBLE
#else
INLINE u64 d_mul(u64 a, u64 b) {
    u64 sign = (a ^ b) & SIGN;
    int ea = exponent_of(a), eb = exponent_of(b);
    if (ea == 0 || eb == 0) return sign;
    u64 x = mantissa_of(a), y = mantissa_of(b);
    u64 x0 = x & 0xffffffff, x1 = x >> 32, y0 = y & 0xffffffff, y1 = y >> 32;
    u64 low = x0 * y0, mid = x1 * y0 + (low >> 32), mid2 = x0 * y1 + (mid & 0xffffffff);
    u64 hi = x1 * y1 + (mid >> 32) + (mid2 >> 32), lo = (mid2 << 32) | (low & 0xffffffff);
    // The product has 105 or 106 bits. Keep 53 or 54, two more, and whether anything is below.
    u64 m = (hi << 14) | (lo >> 50);
    m |= (lo << 14) != 0 ? 1 : 0;
    int e = ea + eb - 1023;
    return (m >> 55) != 0 ? pack(sign, e + 1, m, 3) : pack(sign, e, m, 2);
}
INLINE u64 d_add(u64 a, u64 b) {
    if ((a & ~SIGN) < (b & ~SIGN)) { u64 t = a; a = b; b = t; }
    int ea = exponent_of(a), eb = exponent_of(b);
    if (ea == 0) return a & b & SIGN;
    if (eb == 0) return a;
    u64 sign = a & SIGN;
    u64 x = mantissa_of(a) << 3, y = shift_sticky(mantissa_of(b) << 3, uint(ea - eb));
    if (((a ^ b) & SIGN) == 0) {
        x += y;
        return (x >> 56) != 0 ? pack(sign, ea + 1, shift_sticky(x, 1), 3) : pack(sign, ea, x, 3);
    }
    x -= y;
    if (x == 0) return 0;
    uint up = leading_zeros(x) - 8;
    return pack(sign, ea - int(up), x << up, 3);
}
INLINE u64 d_div(u64 a, u64 b) {
    u64 sign = (a ^ b) & SIGN;
    int ea = exponent_of(a), e = ea - exponent_of(b) + 1023;
    if (ea == 0) return sign;
    u64 x = mantissa_of(a), y = mantissa_of(b), q = 0;
    if (x < y) { x <<= 1; e -= 1; }
    for (int i = 0; i < 55; i++) {
        q <<= 1;
        if (x >= y) { x -= y; q |= 1; }
        x <<= 1;
    }
    return pack(sign, e, (q << 1) | (x != 0 ? 1 : 0), 3);
}
INLINE u64 d_sqrt(u64 a) {
    int e = exponent_of(a) - 1023;
    u64 m = mantissa_of(a);
    if (e & 1) { m <<= 1; e -= 1; }
    // Two bits of m * 2^56 at a time give a bit of the root, 55 in all.
    u64 rest = 0, root = 0;
    for (int i = 54; i >= 0; i--) {
        int at = 2 * i - 56;
        rest = (rest << 2) | (at >= 0 ? (m >> at) & 3 : 0);
        u64 trial = (root << 2) | 1;
        root <<= 1;
        if (rest >= trial) { rest -= trial; root |= 1; }
    }
    return pack(0, e / 2 + 1023, (root << 1) | (rest != 0 ? 1 : 0), 3);
}
#endif
INLINE u64 d_scale(u64 a, int k) {
    int e = exponent_of(a);
    if (e == 0) return a;
    return e + k <= 0 ? a & SIGN : (a & ~(0x7fful << 52)) | (u64(e + k) << 52);
}
#ifndef NATIVE_DOUBLE
INLINE u64 d_from_long(i64 s) {
    if (s == 0) return 0;
    u64 sign = s < 0 ? SIGN : 0, m = s < 0 ? u64(-s) : u64(s);
    uint z = leading_zeros(m);
    return pack(sign, 1023 + 63 - int(z), m << z, 11);
}
/// Nearest whole number, ties to even; `|a| < 2^62`.
INLINE i64 d_round(u64 a) {
    int e = exponent_of(a) - 1075;
    if (e < -53) return 0;
    u64 m = mantissa_of(a);
    i64 r = i64(e >= 0 ? m << e : shift_round(m, uint(-e)));
    return (a & SIGN) ? -r : r;
}
INLINE u64 d_from_float(uint f) {
    u64 sign = u64(f >> 31) << 63;
    int e = int((f >> 23) & 255);
    u64 m = f & 0x7fffff;
    if (e == 0) {
        if (m == 0) return sign;
        uint z = leading_zeros(m) - 11;
        return sign | ((u64(1023 - 149 + 52 - int(z)) << 52) + ((m << z) & FRACTION));
    }
    return sign | (u64(e + 896) << 52) | (m << 29);
}
INLINE uint f_from_double(u64 a) {
    uint sign = uint(a >> 63) << 31;
    int e = exponent_of(a) - 896;
    if (exponent_of(a) == 0) return sign;
    if (e >= 255) return sign | 0x7f800000;
    if (e > 0) return sign | ((uint(e - 1) << 23) + uint(shift_round(mantissa_of(a), 29)));
    return sign | uint(shift_round(mantissa_of(a), uint(30 - e)));
}
#endif
TABLE u64 POWERS[14] = {
    0x3ff0000000000000ul,
    0x3fe62e42fefa39eful,
    0x3fcebfbdff82c58eul,
    0x3fac6b08d704a0bful,
    0x3f83b2ab6fba4e77ul,
    0x3f55d87fe78a6731ul,
    0x3f2430912f86c787ul,
    0x3eeffcbfc588b0c6ul,
    0x3eb62c0223a5c823ul,
    0x3e7b5253d395e7c3ul,
    0x3e3e4cf5158b8ec8ul,
    0x3dfe8cac7351bb23ul,
    0x3dbc3bd650fc2984ul,
    0x3d7816193166d0f7ul,
};
TABLE u64 LOG2_E = 0x3ff71547652b82feul;
TABLE u64 SHARP = 0x3fc0527dbd87e24dul;
TABLE u64 EPSILON = 0x3eb0c6f7a0b5ed8dul;
TABLE u64 THOUSAND = 0x408f400000000000ul;

INLINE u64 d_exp2(u64 t) {
    if ((t & ~SIGN) > THOUSAND) t = (t & SIGN) | THOUSAND;
    i64 k = d_round(t);
    u64 f = d_add(t, d_from_long(-k));
    u64 p = POWERS[13];
    for (int n = 12; n >= 0; n--) p = d_add(d_mul(p, f), POWERS[n]);
    return d_scale(p, int(k));
}

// ---- rows as integers

INLINE int row_exponent(uint largest) {
    if (largest == 0) return 0;
    int e = int(largest >> 23) - 126;
    return e < -126 ? -126 : e;
}
/// `x * 2^(bits - e)` to the nearest whole number, ties to even.
INLINE int quantised(uint x, int e, int bits) {
    int ex = int((x >> 23) & 255);
    uint m = (x & 0x7fffff) | (ex != 0 ? 0x800000u : 0u);
    int down = 150 - bits + e - (ex != 0 ? ex : 1);
    int q = down > 25 ? 0 : int(shift_round(u64(m), uint(down)));
    return (x >> 31) != 0 ? -q : q;
}

// Steps marked "lanes" give a row to 32 threads that run as one (a SIMD group). Each takes every
// 32nd number, or every 32nd group of four, and their results are put together at the end.
// `emulated.cpp` does the same with a loop.
#define LANES 32

/// The largest magnitude among a lane's numbers.
INLINE uint lane_largest(GLOBAL const uint* row, uint n, uint lane) {
    uint largest = 0;
    for (uint c = lane; c < n; c += LANES) {
        uint a = row[c] & 0x7fffffff;
        if (a > largest) largest = a;
    }
    return largest;
}
#ifndef DIGIT_AT
/// Where a digit of a row with `n` numbers is: a plane after the other.
#define DIGIT_AT(row, plane, c, n) (size_t(row) * 3 * (n) + (plane) * (n) + (c))
#endif
/// Inputs of a matrix: three digits, a plane for each. p: numbers in a row.
KERNEL void split(GLOBAL const uint* x [[buffer(0)]], GLOBAL const int* e [[buffer(1)]],
                  GLOBAL DIGIT* out [[buffer(2)]], FIXED uint* p [[buffer(7)]],
                  uint i [[thread_position_in_grid]]) {
    uint n = p[0], row = i / n;
    int q = quantised(x[i], e[row], 22);
    int hi = (q + 128) >> 8, d0 = (hi + 128) >> 8;
    out[DIGIT_AT(row, 0, i % n, n)] = DIGIT(d0);
    out[DIGIT_AT(row, 1, i % n, n)] = DIGIT(hi - d0 * 256);
    out[DIGIT_AT(row, 2, i % n, n)] = DIGIT(q - hi * 256);
}
/// Queries as they are. p: numbers in a row.
KERNEL void whole(GLOBAL const uint* x [[buffer(0)]], GLOBAL const int* e [[buffer(1)]],
                  GLOBAL int* out [[buffer(2)]], FIXED uint* p [[buffer(7)]],
                  uint i [[thread_position_in_grid]]) {
    out[i] = quantised(x[i], e[i / p[0]], 22);
}
// A batch holds tokens of several texts. `places` has two numbers for each token: which text's part
// of the memory is its own, and its position in that text.

/// Picks rows. p: numbers in a row.
KERNEL void pick(GLOBAL const uint* x [[buffer(0)]], GLOBAL const uint* which [[buffer(1)]],
                 GLOBAL uint* out [[buffer(2)]], FIXED uint* p [[buffer(7)]],
                 uint i [[thread_position_in_grid]]) {
    out[i] = x[which[i / p[0]] * p[0] + i % p[0]];
}
/// Keys or values into the memory. p: heads, numbers in a head, most positions.
KERNEL void keep(GLOBAL const uint* x [[buffer(0)]], GLOBAL const int* e [[buffer(1)]],
                 GLOBAL int* memory [[buffer(2)]], GLOBAL const uint* places [[buffer(3)]],
                 FIXED uint* p [[buffer(7)]], uint i [[thread_position_in_grid]]) {
    uint row = i / p[1], c = i % p[1];
    GLOBAL const uint* place = places + row / p[0] * 2;
    memory[(size_t(place[0] * p[0] + row % p[0]) * p[2] + place[1]) * p[1] + c] = quantised(x[i], e[row], 22);
}
KERNEL void keep_exponent(GLOBAL const int* e [[buffer(0)]], GLOBAL int* memory [[buffer(1)]],
                          GLOBAL const uint* places [[buffer(2)]], FIXED uint* p [[buffer(7)]],
                          uint row [[thread_position_in_grid]]) {
    GLOBAL const uint* place = places + row / p[0] * 2;
    memory[(place[0] * p[0] + row % p[0]) * p[2] + place[1]] = e[row];
}

// ---- matrices

#ifndef OWN_PRODUCTS
/// The numbers of a row that are added up in binary32. The products of a place add up to 2^15 at
/// most, as first digits are at most 2^6 and others 2^7, and a lane adds up 2^8 of them.
#define STRETCH 8192
/// A lane's part of a row with `B` inputs: for each, the sums of the products of digits that have
/// the same weight.
template <uint B>
INLINE void lane_products(GLOBAL const char* w, GLOBAL const DIGIT* x, uint n, uint lane,
                                 LOCAL int4* out) {
    for (uint b = 0; b < B; b++) out[b] = int4(0, 0, 0, 0);
    for (uint from = 0; from < n; from += STRETCH) {
        uint to = n - from < STRETCH ? n : from + STRETCH;
        float4 s0[B], s1[B], s2[B], s3[B];
        for (uint b = 0; b < B; b++) s0[b] = s1[b] = s2[b] = s3[b] = float4(0);
        for (uint k = from + lane * 4; k < to; k += LANES * 4) {
            float4 a = digits4(w + k), c = digits4(w + n + k), d = digits4(w + 2 * n + k);
            for (uint b = 0; b < B; b++) {
                GLOBAL const DIGIT* row = x + b * 3 * n + k;
                float4 u = halves4(row), v = halves4(row + n), z = halves4(row + 2 * n);
                s0[b] = fma(a, u, s0[b]);
                s1[b] = fma(c, u, fma(a, v, s1[b]));
                s2[b] = fma(d, u, fma(c, v, fma(a, z, s2[b])));
                s3[b] = fma(d, v, fma(c, z, s3[b]));
            }
        }
        for (uint b = 0; b < B; b++) {
            out[b].x += whole4(s0[b]);
            out[b].y += whole4(s1[b]);
            out[b].z += whole4(s2[b]);
            out[b].w += whole4(s3[b]);
        }
    }
}
#endif
/// The number of a matrix's result from the sums over all lanes.
INLINE uint product(int4 s, int e) {
    i64 sum = i64(s.x) * 16777216 + i64(s.y) * 65536 + i64(s.z) * 256 + i64(s.w);
    return f_from_double(d_scale(d_from_long(sum), e - 36));
}

// ---- norms

/// The sum of the squares of a lane's numbers, in pieces of 24 bits: 32 of them fit in 32 bits.
INLINE uint3 lane_squares(GLOBAL const uint* row, uint n, uint lane, int e) {
    u64 sum = 0;
    for (uint c = lane; c < n; c += LANES) { i64 q = quantised(row[c], e, 24); sum += u64(q * q); }
    return UINT3(uint(sum & 0xffffff), uint((sum >> 24) & 0xffffff), uint(sum >> 48));
}
/// 1 / rms of a row of `n` numbers.
INLINE u64 norm_of(uint3 sums, int e, uint n) {
    u64 sum = u64(sums.x) + (u64(sums.y) << 24) + (u64(sums.z) << 48);
    u64 mean = d_div(d_scale(d_from_long(i64(sum)), 2 * e - 48), d_from_long(i64(n)));
    return d_div(ONE, d_sqrt(d_add(mean, EPSILON)));
}
/// p: numbers in a row.
KERNEL void norm_apply(GLOBAL const uint* x [[buffer(0)]], GLOBAL const u64* factor [[buffer(1)]],
                       GLOBAL const uint* w [[buffer(2)]], GLOBAL uint* out [[buffer(3)]],
                       FIXED uint* p [[buffer(7)]], uint i [[thread_position_in_grid]]) {
    uint y = f_from_double(d_mul(d_from_float(x[i]), factor[i / p[0]]));
    out[i] = f_from_double(d_mul(d_from_float(y), d_from_float(w[i % p[0]])));
}

// ---- attention

/// Turns rows of a head by their position. p: heads, numbers in a head.
KERNEL void turn(GLOBAL const uint* x [[buffer(0)]], GLOBAL const uint* angles [[buffer(1)]],
                   GLOBAL uint* out [[buffer(2)]], GLOBAL const uint* places [[buffer(3)]],
                   FIXED uint* p [[buffer(7)]], uint i [[thread_position_in_grid]]) {
    uint n = p[1], half_n = n / 2, row = i / n, c = i % n, pair = c % half_n;
    uint at = (places[row / p[0] * 2 + 1] * half_n + pair) * 2;
    u64 cs = d_from_float(angles[at]), sn = d_from_float(angles[at + 1]);
    u64 a = d_from_float(x[row * n + pair]), b = d_from_float(x[row * n + pair + half_n]);
    out[i] = f_from_double(c < half_n ? d_add(d_mul(a, cs), d_mul(b, sn) ^ SIGN)
                                      : d_add(d_mul(b, cs), d_mul(a, sn)));
}
// In all below, p: query heads, key heads, numbers in a head, most positions, and the most that any
// token here sees. A row is a query of a token, which sees its text up to itself.

INLINE uint seen(GLOBAL const uint* places, FIXED uint* p, uint row) {
    return places[row / p[0] * 2 + 1] + 1;
}
/// Where in the memory the keys and values begin that a query reads.
INLINE uint region(GLOBAL const uint* places, FIXED uint* p, uint row) {
    return (places[row / p[0] * 2] * p[1] + (row % p[0]) * p[1] / p[0]) * p[3];
}

/// Order of binary32 numbers as integers.
INLINE int ordered(uint f) { return (f >> 31) != 0 ? -int(f & 0x7fffffff) : int(f); }

KERNEL void score(GLOBAL const int* q [[buffer(0)]], GLOBAL const int* qe [[buffer(1)]],
                  GLOBAL const int* k [[buffer(2)]], GLOBAL const int* ke [[buffer(3)]],
                  GLOBAL uint* out [[buffer(4)]], GLOBAL const uint* places [[buffer(5)]],
                  FIXED uint* p [[buffer(7)]], uint i [[thread_position_in_grid]]) {
    uint row = i / p[4], at = i % p[4];
    if (at >= seen(places, p, row)) return;
    uint from = region(places, p, row) + at;
    GLOBAL const int* a = q + row * p[2];
    GLOBAL const int* b = k + size_t(from) * p[2];
    i64 s = 0;
    for (uint c = 0; c < p[2]; c++) s += i64(a[c]) * i64(b[c]);
    uint f = f_from_double(d_scale(d_from_long(s), qe[row] + ke[from] - 44));
    out[i] = f_from_double(d_mul(d_from_float(f), SHARP));
}
INLINE int lane_highest(GLOBAL const uint* s, uint n, uint lane) {
    int best = -0x7fffffff;
    for (uint i = lane; i < n; i += LANES) if (ordered(s[i]) > best) best = ordered(s[i]);
    return best;
}
INLINE uint unordered(int o) { return o < 0 ? 0x80000000u | uint(-o) : uint(o); }
KERNEL void share(GLOBAL const uint* score [[buffer(0)]], GLOBAL const uint* high [[buffer(1)]],
                  GLOBAL i64* out [[buffer(2)]], GLOBAL const uint* places [[buffer(3)]],
                  FIXED uint* p [[buffer(7)]], uint i [[thread_position_in_grid]]) {
    uint row = i / p[4];
    if (i % p[4] >= seen(places, p, row)) return;
    u64 below = d_add(d_from_float(score[i]), d_from_float(high[row]) ^ SIGN);
    out[i] = d_round(d_scale(d_exp2(below), 40));
}
/// The sum of a lane's shares in pieces of 26 bits.
INLINE uint2 lane_total(GLOBAL const i64* share, uint n, uint lane) {
    u64 s = 0;
    for (uint i = lane; i < n; i += LANES) s += u64(share[i]);
    return UINT2(uint(s & 0x3ffffff), uint(s >> 26));
}
INLINE int lane_top(GLOBAL const int* e, uint n, uint lane) {
    int top = -0x7fffffff;
    for (uint i = lane; i < n; i += LANES) if (e[i] > top) top = e[i];
    return top;
}
KERNEL void weigh(GLOBAL const i64* share [[buffer(0)]], GLOBAL const i64* sum [[buffer(1)]],
                  GLOBAL const int* ve [[buffer(2)]], GLOBAL const int* top [[buffer(3)]],
                  GLOBAL int* out [[buffer(4)]], GLOBAL const uint* places [[buffer(5)]],
                  FIXED uint* p [[buffer(7)]], uint i [[thread_position_in_grid]]) {
    uint row = i / p[4], at = i % p[4];
    if (at >= seen(places, p, row)) return;
    int up = 30 + ve[region(places, p, row) + at] - top[row];
    u64 part = d_div(d_from_long(share[i]), d_from_long(sum[row]));
    out[i] = int(d_round(d_scale(part, up < -200 ? -200 : up)));
}
KERNEL void gather(GLOBAL const int* weight [[buffer(0)]], GLOBAL const int* v [[buffer(1)]],
                   GLOBAL const int* top [[buffer(2)]], GLOBAL uint* out [[buffer(3)]],
                   GLOBAL const uint* places [[buffer(4)]], FIXED uint* p [[buffer(7)]],
                   uint i [[thread_position_in_grid]]) {
    uint row = i / p[2], c = i % p[2], n = seen(places, p, row);
    GLOBAL const int* w = weight + row * p[4];
    GLOBAL const int* column = v + size_t(region(places, p, row)) * p[2] + c;
    i64 s = 0;
    for (uint at = 0; at < n; at++) s += i64(w[at]) * i64(column[at * p[2]]);
    out[i] = f_from_double(d_scale(d_from_long(s), top[row] - 52));
}

// ---- the choice of a token

TABLE uint ROUNDS[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u,
};
TABLE uint STARTS[8] = {0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au, 0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u};
/// 1 / n for odd n.
TABLE u64 PARTS[13] = {
    0x3ff0000000000000ul, 0x3fd5555555555555ul, 0x3fc999999999999aul, 0x3fc2492492492492ul,
    0x3fbc71c71c71c71cul, 0x3fb745d1745d1746ul, 0x3fb3b13b13b13b14ul, 0x3fb1111111111111ul,
    0x3fae1e1e1e1e1e1eul, 0x3faaf286bca1af28ul, 0x3fa8618618618618ul, 0x3fa642c8590b2164ul,
    0x3fa47ae147ae147bul,
};
TABLE u64 LN_2 = 0x3fe62e42fefa39eful;
TABLE u64 SQRT_2 = 0x3ff6a09e667f3bcdul;

INLINE uint swapped(uint x) {
    return (x >> 24) | ((x >> 8) & 0xff00) | ((x << 8) & 0xff0000) | (x << 24);
}
INLINE uint turned(uint x, uint n) { return (x >> n) | (x << (32 - n)); }
/// Takes 64 more bytes into a SHA-256.
INLINE void compress(LOCAL uint* state, LOCAL uint* w) {
    uint h[8];
    for (uint i = 0; i < 8; i++) h[i] = state[i];
    for (uint i = 0; i < 64; i++) {
        if (i >= 16) {
            uint a = w[(i + 1) & 15], b = w[(i + 14) & 15];
            w[i & 15] += (turned(a, 7) ^ turned(a, 18) ^ (a >> 3)) + w[(i + 9) & 15] +
                         (turned(b, 17) ^ turned(b, 19) ^ (b >> 10));
        }
        uint t = h[7] + (turned(h[4], 6) ^ turned(h[4], 11) ^ turned(h[4], 25)) +
                 ((h[4] & h[5]) ^ (~h[4] & h[6])) + ROUNDS[i] + w[i & 15];
        uint u = (turned(h[0], 2) ^ turned(h[0], 13) ^ turned(h[0], 22)) +
                 ((h[0] & h[1]) ^ (h[0] & h[2]) ^ (h[1] & h[2]));
        for (uint j = 7; j > 0; j--) h[j] = h[j - 1];
        h[4] += t;
        h[0] = t + u;
    }
    for (uint i = 0; i < 8; i++) state[i] += h[i];
}
/// SHA-256 of 40 bytes: the seed, the position and the number of a block of eight tokens.
INLINE void hashed(GLOBAL const uint* asked, uint block, LOCAL uint* h) {
    uint w[16];
    for (uint i = 0; i < 9; i++) w[i] = asked[i];
    w[9] = swapped(block);
    w[10] = 0x80000000u;
    for (uint i = 11; i < 15; i++) w[i] = 0;
    w[15] = 320;
    for (uint i = 0; i < 8; i++) h[i] = STARTS[i];
    compress(h, w);
}
/// SHA-256 of a byte 0, `m` exponents and their `m` rows of `n` numbers: a leaf of
/// the digest of a text's keys and values.
INLINE void leaf(GLOBAL const int* e, GLOBAL const int* x, uint m, uint n, GLOBAL uint* out) {
    uint h[8], w[16];
    for (uint i = 0; i < 8; i++) h[i] = STARTS[i];
    uint words = m + m * n, carry = 0, all = (words * 4 + 1 + 9 + 63) / 64 * 16;
    for (uint i = 0; i < all; i++) {
        // Each byte comes one later than in its number, as the first is the 0.
        uint next = i < words ? swapped(uint(i < m ? e[i] : x[i - m])) : i == words ? 0x80000000u : 0;
        w[i % 16] = i == all - 1 ? words * 32 + 8 : carry | (next >> 8);
        carry = next << 24;
        if (i % 16 == 15) compress(h, w);
    }
    for (uint i = 0; i < 8; i++) out[i] = swapped(h[i]);
}
/// The leaves over the keys or the values of a layer, for the heads of one text. p: heads, numbers in
/// a head, most positions, tokens of the text, its first head, 0 for keys and 1 for values, and the
/// leaves of the layers before.
KERNEL void leaves(GLOBAL const int* x [[buffer(0)]], GLOBAL const int* e [[buffer(1)]],
                   GLOBAL uint* out [[buffer(2)]], FIXED uint* p [[buffer(7)]],
                   uint i [[thread_position_in_grid]]) {
    uint each = (p[3] + 63) / 64, block = i % each, head = i / each, left = p[3] - block * 64;
    size_t from = size_t(p[4] + head) * p[2] + block * 64;
    leaf(e + from, x + from * p[1], left < 64 ? left : 64, p[1],
         out + (p[6] + (head * 2 + p[5]) * each + block) * 8);
}
/// As in `numbers.rs`.
INLINE u64 d_ln(u64 x) {
    int k = exponent_of(x) - 1023;
    u64 m = (x & FRACTION) | ONE;
    if (m > SQRT_2) { m = d_scale(m, -1); k += 1; }
    u64 z = d_div(d_add(m, ONE ^ SIGN), d_add(m, ONE)), z2 = d_mul(z, z), s = 0;
    for (int n = 12; n >= 0; n--) s = d_add(d_mul(s, z2), PARTS[n]);
    return d_add(d_mul(d_scale(z, 1), s), d_mul(d_from_long(k), LN_2));
}
/// The best of a lane's tokens: how good it is, and which. `asked`: nine words to hash, and the
/// temperature.
INLINE int2 lane_choice(GLOBAL const uint* logits, GLOBAL const uint* asked, uint n, uint lane) {
    int2 best = INT2(-0x7fffffff, 0x7fffffff);
    for (uint block = lane; block * 8 < n; block += LANES) {
        uint h[8];
        if (asked[9] != 0) hashed(asked, block, h);
        for (uint i = 0; i < 8 && block * 8 + i < n; i++) {
            uint x = logits[block * 8 + i];
            if (asked[9] != 0) {
                u64 u = d_scale(d_add(d_from_long(i64(swapped(h[i]))), HALF), -32);
                uint noise = f_from_double(d_ln(d_ln(u) ^ SIGN) ^ SIGN);
                uint warm = f_from_double(d_div(d_from_float(x), d_from_float(asked[9])));
                x = f_from_double(d_add(d_from_float(warm), d_from_float(noise)));
            }
            if (ordered(x) > best.x) best = INT2(ordered(x), int(block * 8 + i));
        }
    }
    return best;
}

// ---- number by number

KERNEL void add(GLOBAL uint* x [[buffer(0)]], GLOBAL const uint* y [[buffer(1)]],
                uint i [[thread_position_in_grid]]) {
    x[i] = f_from_double(d_add(d_from_float(x[i]), d_from_float(y[i])));
}
KERNEL void gate(GLOBAL uint* g [[buffer(0)]], GLOBAL const uint* u [[buffer(1)]],
                 uint i [[thread_position_in_grid]]) {
    u64 x = d_from_float(g[i]);
    uint s = f_from_double(d_div(x, d_add(ONE, d_exp2(d_mul(x ^ SIGN, LOG2_E)))));
    g[i] = f_from_double(d_mul(d_from_float(s), d_from_float(u[i])));
}

#ifndef __METAL_VERSION__
/// Does `i` of a step whose pieces need no other thread.
INLINE void alone(uint step, void* const* b, const uint* p, uint i) {
    typedef uint* U; typedef int* I; typedef u64* D; typedef i64* L; typedef DIGIT* H;
    switch (step) {
        case SPLIT: split(U(b[0]), I(b[1]), H(b[2]), p, i); break;
        case WHOLE: whole(U(b[0]), I(b[1]), I(b[2]), p, i); break;
        case KEEP: keep(U(b[0]), I(b[1]), I(b[2]), U(b[3]), p, i); break;
        case KEEP_EXPONENT: keep_exponent(I(b[0]), I(b[1]), U(b[2]), p, i); break;
        case NORM_APPLY: norm_apply(U(b[0]), D(b[1]), U(b[2]), U(b[3]), p, i); break;
        case TURN: turn(U(b[0]), U(b[1]), U(b[2]), U(b[3]), p, i); break;
        case SCORE: score(I(b[0]), I(b[1]), I(b[2]), I(b[3]), U(b[4]), U(b[5]), p, i); break;
        case SHARE: share(U(b[0]), U(b[1]), L(b[2]), U(b[3]), p, i); break;
        case WEIGH: weigh(L(b[0]), L(b[1]), I(b[2]), I(b[3]), I(b[4]), U(b[5]), p, i); break;
        case GATHER: gather(I(b[0]), I(b[1]), I(b[2]), U(b[3]), U(b[4]), p, i); break;
        case ADD: add(U(b[0]), U(b[1]), i); break;
        case GATE: gate(U(b[0]), U(b[1]), i); break;
        case PICK: pick(U(b[0]), U(b[1]), U(b[2]), p, i); break;
        case LEAVES: leaves(I(b[0]), I(b[1]), U(b[2]), p, i); break;
    }
}
#endif
