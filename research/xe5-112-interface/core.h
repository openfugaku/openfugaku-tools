// Shared between the core (entry.S, core.c) and the unpacked part.
#pragma once
// Our texts: numbers behind those of the firmware, 32 characters each. hook_text in entry.S answers for them.
#define FIRST_TEXT 0x13a0
#define TEXTS 64
#ifndef __ASSEMBLER__
#include "element.h"
extern u16 texts[TEXTS][33];
// An entry of the firmware's image table as it was before one of our pictures took its place
typedef struct {
  volatile u64* entry;
  u64 size, place;
} TakenImage;
#define TAKEN_IMAGES 22
extern TakenImage taken_images[TAKEN_IMAGES];
#endif
