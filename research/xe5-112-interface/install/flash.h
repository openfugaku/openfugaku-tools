// The camera's flash, for the page of the installing card (install.c) and for a new version that an app sends
// (../receive.c): what FUREZ.BIN looks like, and how it gets to its place. Everything goes through the routines of the
// firmware. The includer says which places are its own, ours(), and what has to stand there, byte(); nothing else is
// written. The places come from cards.py and ../build.py.
#pragma once
#include "../element.h"
#ifndef BUFFER
#define BUFFER __attribute__((aligned(256)))
#endif
#define FLASH 0xf0000000ul
#define flash_read ((int (*)(void*, u64, u32, u32))0x149eff8)
#define flash_program ((int (*)(u64, const void*, u32, u32))0x149e5a8)
#define take ((int (*)(u32, int))0x15e82a8)
#define give ((int (*)(u32))0x15e8308)
#define power ((int (*)(u32, u32))0x14c9e3c)
#define clock_get ((int (*)(u32, u32*))0x14ca52c)
#define clock_set ((int (*)(u32, u32))0x14ca484)
#define write_enable ((int (*)(u32))0x14a0260)
#define program_mode ((int (*)(u32))0x149f604)
#define transfer ((int (*)(u64, const void*, u32, u32, u32, u32))0x149cdc0)
#define wait_ready ((int (*)(u32, u32, const void*))0x149d490)
#define W32(a) (*(volatile u32*)(u64)(a))
#define W64(a) (*(volatile u64*)(u64)(a))
static u32 page[64] BUFFER, back[128] BUFFER, sector[1024] BUFFER;
static u32 chip;
// 0 if the flash is the kind that all of this was tried with
static u32 other_chip(void) {
  u64 r = W64(0x1e01950);
  if (W32(0xef5c0)) return 101;
  if (r < 0x1e02000 || r > 0x1e02200) return 102;
  chip = W32(r);
  u64 g = W64(r + 8);
  return W32(g + 0x24) != 0x1000 || W32(g + 0x28) != 256 || W64(g + 0x30) != FLASH ? 103 : 0;
}
static int ours(u32 at);  // the 256 bytes there may be written
static u8 byte(u32 at);   // one of our bytes, 255 around them
static const u8* payload;
#define NAME_WORDS (2 + NAME_SIZE / 4)
static u32 behind;  // bytes of the name and of the second piece in FUREZ.BIN
static u32 store_bytes(void) { return 16 + ((const u32*)payload)[1] + behind; }
// One page, clearing bits only: never erases. Every address that is not ours is refused.
static int program_page(u32 at) {
  if ((at & 255) || !ours(at)) return 90;
  if (take(0x88, -1)) return 91;
  int e = 92;
  if (W32(0x2237c08) == 0x77666555) {
    u32 c = 0;
    power(0x1e, 0);
    int slow = !clock_get(0x21, &c) && c == 0x101;
    if (slow) clock_set(0x21, 0x102);
    e = write_enable(0)                            ? 93
        : program_mode(0)                          ? 94
        : transfer(FLASH + at, page, 256, 1, 1, 0) ? 95
        : wait_ready(0, 0, (const void*)0x1e0194c) ? 96
                                                   : 0;
    if (slow) clock_set(0x21, 0x101);
    power(0x1e, 0x17);
    W32(0x2237c0c) = 0;
  }
  give(0x88);
  return e;
}
static int get(u32 at, u32 bytes) {
  for (u32 i = 0; i < bytes / 4; i++) back[i] = 0x5a5a5a5a;
  return flash_read(back, FLASH + at, bytes, 1);
}
static void fill(u32 at) {
  for (u32 i = 0; i < 256; i++) ((u8*)page)[i] = byte(at + i);
}
// 1 the page is there, 0 it can be written by clearing bits (blank or half written), -1 something else, -2 not readable
static int holds(u32 at) {
  int same = 1, free = 1;
  fill(at);
  for (int r = 0; r < 2; r++) {
    if (get(at, 256)) return -2;
    for (int i = 0; i < 64; i++) same &= back[i] == page[i], free &= !(page[i] & ~back[i]);
  }
  return same ? 1 : free ? 0 : -1;
}
static int all_there(u32 from, u32 bytes) {
  for (u32 at = from; at < from + bytes; at += 256)
    if (holds(at) != 1) return 0;
  return 1;
}
static u32 word_at(u32 at) { return get(at & ~255u, 256) ? 0 : back[(at & 255) / 4]; }
static u32 sum_of(const u32* p, u32 bytes) {  // the sum that the start on the camera forms, too
  u32 c = 0;
  for (u32 i = 0; i < bytes / 4; i++) c = (c >> 1 | c << 31) + p[i];
  return c;
}
// What the program asks for at the end of its code, as piece.S reads it; 0 = it has no second piece
static const u32* wanted_piece(const u32* p) {
  u32 code = p[4 + 5];
  if (p[1] < 0x58 || code < 16 || code > p[1] - 0x48 || code & 3) return 0;
  p += 4 + (0x38 + code) / 4;
  return p[0] == PIECE_MARK ? p : 0;
}
// The interface in RAM is complete: the program, and behind its name the second piece that belongs to it.
static int payload_good(void) {
  const u32* p = (const u32*)payload;
  behind = 0;
  if (p[0] != 0x315a5546 || p[4] != 0x44534d46 || !p[1] || p[1] > COPY_SIZE - 16 || p[1] & 3) return 0;
  if (sum_of(p + 4, p[1]) != p[2]) return 0;
  const u32 *want = wanted_piece(p), *w = p + 4 + p[1] / 4;
  u32 room = COPY_SIZE - 16 - p[1];
  if (room >= 4 * NAME_WORDS && w[0] == NAME_MARK && w[1] == p[2]) {
    behind = 4 * NAME_WORDS;
    w += NAME_WORDS, room -= behind;
  }
  if (!want) return 1;
  if (room < 16 || want[1] > room - 16 || want[1] & 3) return 0;
  for (int i = 0; i < 4; i++)
    if (w[i] != want[i]) return 0;
  behind += 16 + want[1];
  return sum_of(w + 4, want[1]) == want[2];
}
// From 1.1.6 on, FUREZ.BIN says its version in the fourth word of its head. Before that only its sum tells.
static u32 version_of(const u32* head) {
  static const u32 SUMS[] = {0x686083fb, 0x2b38b4b7, 0xa5f08594, 0x6d644b45, 0x55f21d62};  // 1.1.1 to 1.1.5
  if (head[0] != 0x315a5546) return 0;
  for (u32 i = 0; i < 5; i++)
    if (!head[3] && head[2] == SUMS[i]) return 0x10101 + i;
  return head[3];
}
// The name of the program with this sum and version. What stands there counts only if it is that program's and can be
// shown. The versions of FUREZ before 1.1.10 did not have it.
static int read_name(char* z, const u32* w, u32 total, u32 version) {
  const u8* c = (const u8*)(w + 2);
  int i = 0, good = w[0] == NAME_MARK && w[1] == total;
  for (; good && i < NAME_SIZE && c[i]; i++) {
    good = c[i] >= ' ' && (c[i] < 0x7f || c[i] > 0xa0);
    z[i] = c[i];
  }
  z[good ? i : 0] = 0;
  if (good && i) return 1;
  for (i = 0; version > 0x10100 && version < 0x1010a && i < 6; i++) z[i] = "FUREZ"[i];
  return 0;
}
static u32 put(u32 at) {
  int h = holds(at), e;
  if (h == 1) return 0;
  if (h < 0) return 1;
  if ((e = program_page(at))) return e;
  return holds(at) == 1 ? 0 : 2;
}
// 4 KB of what is ours. Pages that only need bits cleared are programmed one by one; only if something else is in the
// way does the firmware's own routine erase and rewrite these 4 KB.
static u32 unit(u32 at) {
  int other = 0;
  u32 e;
  if ((at & 4095) || !ours(at)) return 90;
  for (u32 i = 0; i < 4096; i += 256) {
    int h = holds(at + i);
    if (h == -2) return 91;
    other |= h < 0;
  }
  if (other) {
    for (u32 i = 0; i < 4096; i++) ((u8*)sector)[i] = byte(at + i);
    if (flash_program(FLASH + at, sector, 4096, 1)) return 92;
  } else {
    for (u32 i = 0; i < 4096; i += 256)
      if (ours(at + i) && (e = put(at + i))) return e;
  }
  return all_there(at, 4096) ? 0 : 93;
}
