// Transitions: the same everywhere. The new page fades in softly and the old one stays until then; nothing slides.
// The firmware can fade elements whose a64 is set, picture by picture (command ANIMEFADE); fade() starts that when the
// page changes. How the selection moves within a page is in change.h.
#pragma once
#include "change.h"
#include "toolkit.h"
#define FADE_MS 180
typedef void (*Animation)(int on, u32 kind, u32 axis, int from, int until, int ms, int curve, int, u64 loop, u64, u64,
                          u64, u64, void (*end)(void), u64 go_on);
#define animation ((Animation)0x64f06f4)
#define MENU_OPEN (*(volatile u32*)0x2640c28)  // firmware: 1 = some menu is open (the quick menu too)
#define PAGE_MAIN                                                                                                      \
  0x100  // Page ids: main pages 0x100 + category + sheet << 4, sub pages bit 31 + checksum of the title, fixed pages
         // below 0x100
#define PAGE_PHOTO 1
#define PAGE_PLAYBACK 2
// The firmware's motion between two pages, 0 = none. 4 = to or from a page behind a choice: until it ends the firmware
// draws the page below once more, which must not be shown. It starts no other motion and draws no new page before it
// has heard of the end, and our fade takes the place of the motion: fade_off() reports the end.
#define MOTION (*(volatile u32*)0x5f8dd20)
#define motion_ended ((void (*)(void))0x60c2d08)
static u32 fade_before;  // the page before fade_page, the one shown; fade_at: start of the fade
static void retry(void);
static void fade_off(void) {
  fade_at -= FADE_MS;
  animation(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
  motion_ended();
  retry();
}  // to the end
// A fade that changes nothing: fade_off() is called after `ms`
static void wait(int ms) { animation(1, 0x10, 0, 100, 100, ms, 0, 0, 0, 0, 0, 0, 0, fade_off, 0x60c2e34); }
// fade_next: page being built
static int fade_running(void) { return fade_next != fade_page || clock_ms() - fade_at < FADE_MS + 120; }
static void fade(u32 k) { fade_next = k; }  // the last call wins: a choice window lies above its page
// The picture is built (replaces bl 0x64f04ec at 0x64f21dc): if the page has changed, the fade starts here
int step(void) {
  headed = 0;
  u32 t = clock_ms() - fade_at;
  if (fade_next != fade_page && MOTION != 4) {
    t = 0;
    fade_before = fade_page;
    fade_page = fade_next;
    fade_at = clock_ms();
    fade_kind = NEW_PAGE;
  } else if (changing) {
    fade_kind = changing;
    fade_at = clock_ms();
    t = 0;
  }
  changing = 0;
  if (fade_kind != NEW_PAGE && t < FADE_MS)  // only the new state takes part; afterwards all do, or wait() never ends
    for (int i = 0; i < 21; i++)
      for (u32* k = *(u32**)(0x5ef4dd8UL + 16 * i); k; k = *(u32**)k) k[0x4c / 4] = IS_FRESH(i);
  if (!t || (t < FADE_MS - 30 && !*(volatile u32*)0x5ef5278)) {  // the firmware sometimes aborts it: go on where it was
    // A picture every 30 ms, and the firmware ends one step before the final value: aim one step beyond 100
    int n = (FADE_MS - t) / 30, least = fade_kind == NEW_PAGE ? 20 : 0,
        from = n > 1 ? least + (100 - least) * t / FADE_MS : 100;
    if (fade_kind == ROLL)
      animation(1, 1, 0, roll * (int)(FADE_MS - t) / FADE_MS, 0, FADE_MS - t, 0, 0, 0, 0, 0, 0, 0, 0, 0x60c2e34);
    else
      animation(1, 0x10, 0, from, n > 1 ? from + ((100 - from) * n + n - 2) / (n - 1) : 100, FADE_MS - t, 0, 0, 0, 0, 0,
                0, 0, fade_off, 0x60c2e34);
  }
  return ((int (*)(void))0x64f04ec)();
}
static int has_picture(u32 k) { return k <= PAGE_PLAYBACK; }
static int was(int (*f)(u32)) {
  return f(fade_page) || (fade_running() && f(fade_before));
}  // was true for the page the fade comes from
static int backdrop_new(void) {
  return was(has_picture);
}  // the black background only fades in over a photo, otherwise it is already there
static void fixed_page(u32 k) {
  fade(k);
  fadable = fade_running();
}
// The firmware starts a motion (sideways push when a sub page opens): dropped in the menus, only its end is still
// reported
void motion(int on, u32 kind, u32 axis, int from, int until, int ms, int curve, int x, u64 s, u64 a, u64 b, u64 c,
            u64 d, void (*end)(void)) {
  if (on && kind == 1 && MENU_OPEN) {
    kind = 0x10;
    axis = 0;
    from = until = 100;
    ms = 30;
    curve = 0;
  }
  ((void (*)(int, u32, u32, int, int, int, int, int, u64, u64, u64, u64, u64, void (*)(void)))0x6091d34)(
      on, kind, axis, from, until, ms, curve, x, s, a, b, c, d, end);
}
// Between two pages the firmware shows an empty picture: in the menu the old page stays instead. While closing it
// draws the quick menu once more with wrong values: that is dropped as well
static u32 left_out;  // time of a picture that must not be shown (leave_out() in menu.c)
void present(void) {
  if (left_out) {
    left_out = 0;
    *(volatile u32*)(0x29b43e8UL + 0x24000 + 0x1964) = 0;
    return;
  }
  if (has_picture(fade_page)) return;
  if (MENU_OPEN && fade_next == fade_page)
    for (int i = 0; i < 21; i++)
      if (*(volatile u64*)(0x5ef4dd8UL + 16 * i)) return;
  if (!MENU_OPEN && fade_page != 4) return;
  *(volatile u32*)(0x29b43e8UL + 0x24000 + 0x1964) = 0;
}
