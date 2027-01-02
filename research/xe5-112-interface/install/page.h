// What the page of the installing card (install.c) and the page of an update (../update.h) are made of
#pragma once
#include "../brand.h"
static int line(El* m, const char* s, int y, int h, u32 c) { return write_text(m, s, MARGIN, y, h, c, 0, 0); }
static char* add(char* z, const char* s) {
  while (*s) *z++ = *s++;
  *z = 0;
  return z;
}
static char* add_version(char* z, u32 v) {
  for (int at = 16; at >= 0; at -= 8) {
    u32 part = v >> at & 255;
    if (part > 99) *z++ = '0' + part / 100;
    if (part > 9) *z++ = '0' + part / 10 % 10;
    *z++ = '0' + part % 10;
    if (at) *z++ = '.';
  }
  *z = 0;
  return z;
}
// "FUREZ 1.1.10", or "Version 1.1.10" without a name
static char* add_what(char* z, const char* name, u32 v) {
  z = add(z, *name ? name : v ? "Version" : "");
  return v ? add_version(add(z, " "), v) : z;
}
