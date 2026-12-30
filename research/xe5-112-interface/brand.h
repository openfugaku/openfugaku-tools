// Mark and version, the same in the interface and on the page of the installing card (install/install.c)
#pragma once
#include "toolkit.h"
#define INTERFACE_VERSION "1.1.11"  // install/cards.py also writes it into the head of FUREZ.BIN
#define QUIET 0x8a847a              // icons that are not selected
// The mark (mark.py), small, where other pages have their title
static void brand(El* e, int left) {
  draw(image(e, IMAGE_SMALL_MARK, left, Y_HEAD - 30, 40 * 74 / 100 * across(1) / 100, 40, NORMAL));
}
