// Switching off: the mark of the splash screen once more, with a short goodbye. The screen is dark for
// about a second and a half then, and in it the firmware flashes its page "Sensor cleaning" for a twentieth of a
// second. That page is left out, and the goodbye fades in and stays until the screen goes off with the power. It costs
// no time: the camera goes on switching off behind it. Halfway the firmware stops drawing, so there is no fade out.
#pragma once
#include "fade.h"
#include "film.h"
// Marks of the firmware, boPowKeyStatus and boAutoPowOffStatus in its log: switched off by hand, or by itself
#define SWITCHED_OFF (*(volatile u32*)0x2a2c8dc | *(volatile u32*)0x2a2c8d8)
#define SCENE (*(volatile u16*)0x5f8dfb8)  // what the firmware is drawing
#define SCENE_DARK 712
#define SCENE_CLEANING 717
#define PAGE_GOODBYE 27  // its number for the fade (fade.h)
#define GOODBYE_MS 3000  // no longer, should the camera still have something to do with a dark screen
static u32 goodbye_at;
int busy(void);
static void busy_page(int kind);
// The firmware has drawn everything of a picture and goes on to finish it. In the dark ones there is nothing yet.
void goodbye(void) {
  if (!SWITCHED_OFF || SCENE != SCENE_DARK) {
    goodbye_at = 0;
    int kind = splash_on ? 0 : busy();
    if (kind) busy_page(kind);
    return;
  }
  if (!goodbye_at) goodbye_at = clock_ms() | 1;
  if (clock_ms() - goodbye_at > GOODBYE_MS) return;
  screen720 = 1;
  register_images();
  fixed_page(PAGE_GOODBYE);
  El* m = copy(TEXT_TEMPLATE);
  m->a48 = 4;
  draw(box(m, 0, 0, OUR_W, 480, 0, 100));
  emblem(m, 100);
  draw(text_element(m, store_text(german() ? "Bis bald" : "See you soon"), OUR_W / 2, 424, 22, MUTED, 2, 0));
  screen720 = 0;
}
// The page "Sensor cleaning" becomes a dark one. The goodbye covers the rest of it, or, when the sensor is cleaned from
// the menu, a page of its own (busy.h).
static int cleaning;
u32 scene_instead(u32 scene) {
  cleaning = scene == SCENE_CLEANING;
  return cleaning ? SCENE_DARK : scene;
}
