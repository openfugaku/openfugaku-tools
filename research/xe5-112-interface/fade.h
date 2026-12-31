// Transitions: the same everywhere. The new page fades in softly and the old one stays until then; nothing slides.
// The firmware can fade elements whose a64 is set, picture by picture (command ANIMEFADE); fade() starts that when the
// page changes. How the selection moves within a page is in change.h.
#pragma once
#include "change.h"
#include "toolkit.h"
#define FADE_MS (fade_kind == NEW_PAGE ? 180 : 120)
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
// has heard of the end. Our fades take the place of the motion, so each of them reports it when it is over.
#define MOTION (*(volatile u32*)0x5f8dd20)
static void (*motion_end)(void);  // what the firmware does then: for some pages only this draws the new one
static void motion_over(void) {
  if (MOTION && motion_end) motion_end();
}
static u32 fade_before;  // the page before fade_page, the one shown; fade_at: start of the fade
static void retry(void);
static int loading(void);
static void fade_off(void) {
  fade_at -= FADE_MS;
  animation(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
  motion_over();
  retry();
}  // to the end
// A fade that changes nothing: fade_off() is called after `ms`. Fades are only started while the firmware draws or by
// the end of one, never by a key: that comes in another task, and a step just being made would reach the screen broken
// (the live view flashed through the menu)
static int rest = 100;  // opacity of what takes part, once the fade is over
static void wait(int ms) { animation(1, 0x10, 0, rest, rest, ms, 0, 0, 0, 0, 0, 0, 0, fade_off, 0x60c2e34); }
// fade_next: page being built
static int fade_running(void) { return fade_next != fade_page || clock_ms() - fade_at < FADE_MS + 120; }
static int has_picture(u32 k) { return k <= PAGE_PLAYBACK; }
static int playing;        // the last picture was a stored photo, not the live view; menus in between do not change it
static void fade(u32 k) {  // the last call wins: a choice window lies above its page
  fade_next = k;
  if (has_picture(k)) playing = k == PAGE_PLAYBACK;
}
// The picture is built (replaces bl 0x64f04ec at 0x64f21dc): if the page has changed, the fade starts here
int step(void) {
  headed = 0;
  loading();  // it watches how long the menu counts as closed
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
  // Only the layers of an old state or of a rolling list take part. Otherwise all do: a fade without any part never
  // ends, and neither does the firmware's own motion after it
  if (!fresh_layers) dying = 0;
  const int rolling = fade_kind == ROLL && t < FADE_MS && fresh_layers;
  if (dying || rolling)
    for (int i = 0; i < 21; i++)
      for (u32* k = *(u32**)(0x5ef4dd8UL + 16 * i); k; k = *(u32**)k) k[0x4c / 4] = fresh_layers >> i & 1;
  const int other = rest != (dying ? 0 : 100);
  if (other) rest = 100 - rest;
  // The firmware sometimes aborts it: go on where it was. An old state never stays, however late it was drawn, and what
  // still runs for one must not take a whole page away
  if (!t || other || (!*(volatile u32*)0x5ef5278 && (dying || t < FADE_MS - 30))) {
    // A picture every 30 ms, and the firmware ends one step before the final value: aim one step beyond it
    int n = t < FADE_MS ? (int)(FADE_MS - t) / 30 : 0, ms = n > 1 ? FADE_MS - (int)t : 30,
        first = fade_kind == NEW_PAGE ? 20 : 100, from = n > 1 ? first + (rest - first) * (int)t / FADE_MS : rest;
    if (rolling && !dying) animation(1, 1, 0, roll * ms / FADE_MS, 0, ms, 0, 0, 0, 0, 0, 0, 0, motion_over, 0x60c2e34);
    else
      animation(1, 0x10, 0, from, n > 1 ? from + ((rest - from) * n + (rest ? n - 2 : 0)) / (n - 1) : rest, ms, 0, 0, 0,
                0, 0, 0, 0, fade_off, 0x60c2e34);
  }
  dying = 0;
  fresh_layers = 0;
  return ((int (*)(void))0x64f04ec)();
}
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
  if (on) motion_end = end;
  if (on && kind == 1 && MENU_OPEN) {
    kind = 0x10;
    axis = 0;
    from = until = rest;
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
