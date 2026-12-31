// The frames over the live picture (focus, recognized subject): the same fine line, with rounded corners and a calmer
// green and red. The firmware keeps their outline as a drawing with letters for the steps and one row of numbers: the
// line, two colours, the number of steps, the points. We take its line and put in our steps.
#pragma once
#include "toolkit.h"
typedef struct {
  u32 steps, numbers;
  const char* step;
  u32* number;  // float
} Outline;
#define FRAME_FIRMWARE ((void (*)(u32, u32*, const Outline**, u16*, u16*, const u16*))0x159dea8)
// v / 16 as a float
static u32 real(u32 v) {
  if (!v) return 0;
  int s = __builtin_clz(v);
  return ((u32)(154 - s) << 23) + (v << s << 1 >> 9);
}
// kind: 1 = only the corners, 7 = a cross, 8 = one line, all others a whole frame. line: from [4] the length of the
// corners, from [6] red, green and blue
void frame_outline(u32 kind, u32* line, const Outline** to, u16* w, u16* h, const u16* shape) {
  static ROOMY u32 number[57];
  static const Outline whole = {13, 41, "NSRRMCLCLCLCE", number}, corners = {20, 57, "NSRRMLCLMLCLMLCLMLCL", number};
  // One corner: distances from both sides, 1 = control point, 2 = end of the curve, 3 = end of the line
  static const u8 corner[12] = {0, 3, 0, 2, 0, 1, 1, 0, 2, 0, 3, 0};
  // In focus, not in focus, white like our values: in sixteenths
  static const u8 calm[3][3] = {{7, 14, 8}, {15, 5, 4}, {16, 16, 15}};
  const int cut = kind == 1;
  if (kind < 9) {
    // Positive floats compare like integers, and one step of the exponent (1 << 23) is a factor of two: a red that
    // is not twice as bright as green is our gold.
    u32 red = line[6], green = line[7], blue = line[8];
    int now = green > red && green > blue             ? 0
              : red > green + (1 << 23) && red > blue ? 1
              : red && red == green && red == blue    ? 2
                                                      : 3;
    for (int j = 0; now < 3 && j < 3; j++) line[6 + j] = real(calm[now][j]);
  }
  FRAME_FIRMWARE(kind, line, to, w, h, shape);
  u32 size[2] = {shape[4] * 16u, shape[5] * 16u}, least = size[0] < size[1] ? size[0] : size[1];
  if (kind == 7 || kind == 8 || least < 128) return;
  u32 length = (line[4] & 0xffff) * 16, r = cut ? length * 2 / 3 : least / 8;
  if (r > 144) r = 144;
  u32 inset[4] = {0, r * 45 / 100, r, length}, *n = number;
  for (; n < number + 8; n++) *n = (*to)->number[n - number];
  *n++ = real(cut ? 16 * 16 : 9 * 16);
  for (int q = 0; q < 4; q++)
    for (int i = cut ? 0 : 2; i < (cut ? 12 : 10); i += 2) {
      int p[2] = {corner[i], corner[i + 1]};
      for (int turn = q; turn; turn--) {
        int x = p[0];
        p[0] = 7 - p[1];
        p[1] = x;
      }
      for (int j = 0; j < 2; j++) *n++ = real(p[j] > 3 ? size[j] - inset[7 - p[j]] : inset[p[j]]);
    }
  *to = cut ? &corners : &whole;
}
