// While the camera stores a photo (that takes a moment when a recipe uses clarity) or cleans the sensor: one large word
// that says so, with a soft light going through it, and small below it the mark. The splash screen has the same two
// places the other way round. This replaces the firmware's pages "STORING" and "SENSOR CLEANING" together with their
// wheel of dots, and costs no time: the camera goes on working behind it.
#pragma once
#include "bye.h"
#define PAGE_BUSY 28       // its number for the fade (fade.h)
#define SCENE_STORED 208   // these two are black, for a moment after a photo was stored
#define SCENE_CLEANED 714  // or the sensor was cleaned: there the word goes out
#define S_BUSY 60          // 96 pixels in the viewfinder; the firmware leaves out text with more than about 100
#define LIGHT_MS 1500      // one way of the light through the word
#define LIGHT_W 170        // it reaches this far to both sides
#define LEAST 42           // how bright the word is without it, in %
#define UNLIT 0x66635a     // the same as a colour
#define OUT_MS 240
// The function that draws a scene, from the firmware's table with 64 bytes for each
#define DRAWN_BY(scene) (*(volatile u32*)(0x651e5f0UL + 64 * (u64)(scene)))
enum { STORING = 1, CLEANING, DONE };
static u32 busy_at, busy_until;
static u32 busy_text = 0x111;  // the firmware's text on its page: STORING, but also PROCESSING and others
int busy(void) {
  u32 s = SCENE, by = s - 1 < 1000 ? DRAWN_BY(s) : 0;
  if (s == SCENE_DARK && (cleaning || SWITCHED_OFF)) return SWITCHED_OFF ? 0 : CLEANING;
  if (by == 0x61b294c || by == 0x61b2e68) return STORING;
  return (s == SCENE_STORED || s == SCENE_CLEANED || s == SCENE_DARK) && busy_until &&
                 clock_ms() - busy_until < OUT_MS + 200
             ? DONE
             : 0;
}
// The firmware's wheel of dots is left out then, and in the goodbye
int hides_wheel(void) { return busy() || SWITCHED_OFF; }
static u32 capitalize(const u16*, int, int);
static void busy_page(int kind) {
  static u32 shown;
  u32 t = clock_ms(), id;
  if (!busy_until || t - busy_until > 500) busy_at = t;
  u32 out = kind == DONE ? (t - busy_until) * 100 / OUT_MS : 0;
  if (kind != DONE) {
    busy_until = t | 1;
    shown = kind == CLEANING ? 0x20c : busy_text;
  }
  screen720 = 1;
  register_images();
  fade(PAGE_BUSY);
  fadable = 1;  // wait() below only ends if something on the page takes part
  El* m = copy(TEXT_TEMPLATE);
  m->a48 = 4;
  draw(box(m, 0, 0, OUR_W, 480, 0, 100));
  if (out) {
    m->a48 = 1;
    draw(box(m, 0, 0, OUR_W, 480, 0, out < 100 ? (int)out : 100));
  }
  m->a48 = 2;
  int w = 40 * 74 / 100 * across(1) / 100;
  draw(image(m, IMAGE_SMALL_MARK, (OUR_W - w) / 2, 404, w, 40, DIM));
  w = 0;
  if ((id = capitalize(TEXT(shown, 0), german(), 1))) {
    int h = fit_name(id, S_BUSY, OUR_W - 2 * MARGIN, 0), b = text_width(slot_text(id), h, 0);
    for (const u16* z = slot_text(id); !b && *z; z++) w += h;  // letters that Geist lacks are square
    if (!b) b = w;
    int x = (OUR_W - b) / 2, end = x + b + 4, y = 240 - h / 2, lit = t - busy_at >= FADE_MS,
        at = (int)((t - busy_at - FADE_MS) % LIGHT_MS) * (b + 2 * LIGHT_W) / LIGHT_MS + x - LIGHT_W;
    draw(text_element(m, id, x, y, h, lit ? BRIGHT : UNLIT, 0, 0));
    m->a48 = 1;
    // What the light does not reach is covered with black, in strips of 6 pixels where it changes
    for (x -= 4; lit && x < end;) {
      int far = x < at ? at - x : x - at, v = far < LIGHT_W ? 100 - far * 100 / LIGHT_W : 0,
          to = v                              ? x + 6
               : x < at && at - LIGHT_W < end ? at - LIGHT_W + 1
                                              : end;
      v = LEAST + v * v * (300 - 2 * v) / 10000 * (100 - LEAST) / 100;  // soft at both ends
      draw(box(m, x, y, to - x, h + 8, 0, 100 - v));
      x = to;
    }
  }
  screen720 = 0;
  if (!fade_running()) wait(30);
}
