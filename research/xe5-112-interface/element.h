#pragma once
typedef unsigned char u8;
typedef unsigned short u16;
typedef short s16;
typedef unsigned int u32;
typedef unsigned long u64;
typedef struct {
  u32 a0, a4, image, ac, a10, a14, type;
  s16 x, y, x2, y2;
  u16 w, h;
  u32 a28, a2c, a30;
  s16 x3, y3;  // clipping rectangle, 0 = none
  u16 clip_w, clip_h;
  u16 sw, sh;
  u32 a40;
  u16 zx, zy;
  u32 a48;
  u8 op, b, g, r, op2, b2, g2, r2, op3, b3, g3, r3;
  u32 a58, a5c, a60, a64;
} El;
