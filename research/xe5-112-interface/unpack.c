// Unpacks the drawing code, type, icons and texts (LZMA, raw stream, lc 0, lp 2, pb 2) from the free area to their
// place in an image of the firmware. The firmware reloads its images at start-up, so this happens at the first drawing
// and is checked at every one.
#include "element.h"
#define DATA_PLACE ((u8*)0x8c5000UL)
extern u8 data_end[];
extern const u8 data_packed[];
__attribute__((section(".data.sum"))) volatile u32 data_sum = 1;  // set by build.py
extern int splash_on;
int planes_held;  // pictures for which the live picture waited (hook_planes in entry.S)
typedef u16 W;
static const u8* input;
static u32 range, value;
static int get_bit(W* p) {
  if (range < 1u << 24) {
    range <<= 8;
    value = value << 8 | *input++;
  }
  u32 g = (range >> 11) * *p;
  if (value < g) {
    range = g;
    *p += (2048 - *p) >> 5;
    return 0;
  }
  range -= g;
  value -= g;
  *p -= *p >> 5;
  return 1;
}
static u32 tree(W* p, int n) {
  u32 m = 1;
  for (int i = n; i; i--) m = m << 1 | get_bit(p + m);
  return m - (1u << n);
}
static u32 reverse_tree(W* p, int n) {
  u32 m = 1, r = 0;
  for (int i = 0; i < n; i++) {
    int b = get_bit(p + m);
    m = m << 1 | b;
    r |= (u32)b << i;
  }
  return r;
}
static u32 long_mark(W* p, u32 at) {  // at: place within a word, 0-3
  if (!get_bit(p)) return tree(p + 2 + 8 * at, 3);
  if (!get_bit(p + 1)) return 8 + tree(p + 34 + 8 * at, 3);
  return 16 + tree(p + 66, 8);
}
#define LIT 1200
#define PROBABILITIES (LIT + 4 * 768)
// Behind the data in the same image of the firmware (interface.ld)
static __attribute__((section(".bss.work"), aligned(256))) W work[PROBABILITIES];
static void unpack(u8* z, u8* end) {
  W* p = work;
  for (int i = 0; i < PROBABILITIES; i++) p[i] = 1024;
  W *is_match = p, *is_rep = p + 48, *r0 = p + 60, *r1 = p + 72, *r2 = p + 84, *r0l = p + 96, *len = p + 144,
    *rep_len = p + 466, *pos_slot = p + 788, *special = p + 1044, *off = p + 1184;
  const u8* start = z;
  input = data_packed + 1;
  range = 0xffffffff;
  value = 0;
  for (int i = 0; i < 4; i++) value = value << 8 | *input++;
  u32 s = 0, d0 = 0, d1 = 0, d2 = 0, d3 = 0;
  while (z < end) {
    u32 at = (u64)z & 3;
    if (!get_bit(is_match + 4 * s + at)) {
      W* l = p + LIT + 768 * at;
      u32 m = 1;
      if (s >= 7) {
        u32 v = z[-(long)d0 - 1];
        do {
          u32 vb = v >> 7 & 1;
          v <<= 1;
          u32 b = get_bit(l + ((1 + vb) << 8) + m);
          m = m << 1 | b;
          if (vb != b) break;
        } while (m < 256);
      }
      while (m < 256) m = m << 1 | get_bit(l + m);
      *z++ = m;
      s = s < 4 ? 0 : s < 10 ? s - 3 : s - 6;
      continue;
    }
    u32 n;
    if (get_bit(is_rep + s)) {
      if (!get_bit(r0 + s)) {
        if (!get_bit(r0l + 4 * s + at)) {
          s = s < 7 ? 9 : 11;
          *z = z[-(long)d0 - 1];
          z++;
          continue;
        }
      } else {
        u32 t;
        if (!get_bit(r1 + s)) t = d1;
        else {
          if (!get_bit(r2 + s)) t = d2;
          else {
            t = d3;
            d3 = d2;
          }
          d2 = d1;
        }
        d1 = d0;
        d0 = t;
      }
      n = long_mark(rep_len, at);
      s = s < 7 ? 8 : 11;
    } else {
      d3 = d2;
      d2 = d1;
      d1 = d0;
      n = long_mark(len, at);
      s = s < 7 ? 7 : 10;
      u32 k = tree(pos_slot + (n < 4 ? n : 3) * 64, 6);
      d0 = k;
      if (k >= 4) {
        int f = (k >> 1) - 1;
        d0 = (2 | (k & 1)) << f;
        if (k < 14) d0 += reverse_tree(special + d0 - k, f);
        else {
          u32 r = 0;
          for (int i = f - 4; i; i--) {
            if (range < 1u << 24) {
              range <<= 8;
              value = value << 8 | *input++;
            }
            range >>= 1;
            u32 b = value >= range;
            if (b) value -= range;
            r = r << 1 | b;
          }
          d0 += (r << 4) + reverse_tree(off, 4);
        }
      }
      if (d0 >= (u64)(z - start)) return;  // end of the stream, or a damaged one that points before the data
    }
    for (n += 2; n && z < end; n--) {
      *z = z[-(long)d0 - 1];
      z++;
    }
  }
}
// Calls and page addresses are packed with their target (absolute() in build.py): back to the distance, then the
// checksum
static int sum_matches(void) {
  u32 s = 0, i = 0;
  for (u32* p = (u32*)DATA_PLACE; p < (u32*)data_end; p++, i++) {
    u32 w = *p;
    if (w >> 26 == 0x25) w = 0x94000000 | ((w - i) & 0x3ffffff);
    if ((w & 0x9f000000) == 0x90000000) {
      u32 page = ((w >> 3 & 0x1ffffc) | (w >> 29 & 3)) - (i >> 10);
      w = (w & 0x9f00001f) | (page & 3) << 29 | (page & 0x1ffffc) << 3;
    }
    s += * p = w;
  }
  return s == data_sum;
}
// The new code has to reach memory before any core fetches it
static void publish(const u8* from, const u8* to) {
  u64 types;
  __asm__("mrs %0, ctr_el0" : "=r"(types));
  u64 d = 4UL << (types >> 16 & 15), i = 4UL << (types & 15);
  for (u64 a = (u64)from & ~(d - 1); a < (u64)to; a += d) __asm__ volatile("dc cvau, %0" : : "r"(a));
  __asm__ volatile("dsb ish");
  for (u64 a = (u64)from & ~(i - 1); a < (u64)to; a += i) __asm__ volatile("ic ivau, %0" : : "r"(a));
  __asm__ volatile("dsb ish\n isb");
}
int data_state;  // 1 = all there, 0 = not yet, -1 = failed; every entry asks it (entry.S)
// Called while drawing: 1 = all there. The last four bytes of the data are a marker: if it is missing, the place was
// overwritten and is filled again. If that fails, the whole interface stays off and the camera shows its usual one. The
// table entry of the canister then points to its neighbour
int ensure_data(void) {
  static int tries;
  if (data_state > 0 && ((volatile u32*)data_end)[-1] == 0x46555245) return 1;
  if (data_state < 0) return 0;
  data_state = 0;
  if (tries++ < 20) {
    unpack(DATA_PLACE, data_end);
    int whole = sum_matches();
    if (whole) publish(DATA_PLACE, data_end);
    data_state = whole;
    *(volatile u64*)(0x68d2c8UL + 16 * 0xa97 + 8) = *(volatile u64*)(0x68d2c8UL + 16 * 0xa96 + 8);
  }
  if (!data_state) {
    data_state = -1;
    splash_on = 0;
  }
  return data_state > 0;
}
