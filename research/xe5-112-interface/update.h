// The page of a new version that an app has sent (receive.c): from which version to which, MENU/OK to put it in, BACK
// for later. It lies over the live picture or a photo, waits for the end of a menu or a take, and looks like the page
// of the installing card. The camera works on below.
#pragma once
#include "bye.h"
#include "install/page.h"
#include "receive.h"
#define PAGE_UPDATE 30  // its number for the fade (fade.h)
int update_shown;       // while it is, the firmware draws no focus frame (hook_focus_frame in entry.S)
u32 own_version(void) {
  u32 v = 0, part = 0;
  for (const char* z = INTERFACE_VERSION;; z++) {
    if (*z >= '0') {
      part = part * 10 + *z - '0';
      continue;
    }
    v = v << 8 | part;
    part = 0;
    if (!*z) return v;
  }
}
// While the menu goes to its other part or comes and goes, the firmware counts it as closed
static int soon(u32 since, u32 ms) { return since && clock_ms() - since < ms; }
static int loading(void);
static u32 seen, seen_at;  // the offer that is in the picture, and since when
// Two clocks of the firmware dim the screen and switch the camera off when nobody does anything. It starts them anew for
// each key that it gets. Those that stay with this interface it never sees, nor does it count what an app sends.
#define OFF_CLOCK ((void (*)(void))0x2f42110)
static void awake(void) {
  if (SWITCHED_OFF) return;
  ((void (*)(void))0x2f42524)();
  OFF_CLOCK();
  if (*(u32*)0x2a2c3a8 == 3) ((void (*)(void))0x2f42394)();
}
// The firmware hands its settings to a phone that asks while our menu is open: the next list then waits until the phone
// has them all, about two seconds, and after that the firmware goes back to the live view. So the answer is "not now"
// with an open menu, and on the way to a page, when the firmware counts it as closed for a moment. The phone asks again.
static int menu_moves(void) {
  return soon(opening, 5000) || soon(switching, 5000) || soon(way, 5000) || soon(entering, 12000);
}
int menu_in_use(void) { return MENU_OPEN || menu_moves(); }
static int update_open(void) {
  const int s = update_state;
  if (update_traffic && !SWITCHED_OFF) {
    update_traffic = 0;
    OFF_CLOCK();
  }
  if (s == NO_UPDATE || s == LATER || s == SEEN || (s == NOT_WRITTEN && update_away)) update_shown = 0;
  else if (!MENU_OPEN && !TAKE_RUNS && !loading() && !menu_moves()) update_shown = 1;
  if (!update_shown) seen = 0;
  return update_shown;
}
// The flash is written in blocks of 4 KB, and each of them takes as long as the camera wants. The bar does not jump
// with them but glides, always a little ahead of what is written.
static int bar(int w) {
  static u32 drawn;
  static int x;  // in 1/64 pixel
  const u32 t = clock_ms();
  const int past = t - drawn < 200 ? (int)(t - drawn) : 200, goal = 64 * w * (int)update_done / 100 + 64 * w / 50;
  drawn = t;
  if (!update_done && x > goal) x = 0;
  x += (goal - x) * past / (past + 300);
  return x < 64 ? 1 : x / 64 < w ? x / 64 : w;
}
static void update_page(void) {
  static const char* const PAGES[][2][4] = {
      // title, two lines, what MENU/OK does
      [OFFERED] = {{"New version", "Writes into the camera's memory.", "Is the battery full?", "Install"},
                   {"Neue Version", "Schreibt in den Speicher", "der Kamera. Akku voll?", "Einbauen"}},
      [WRITING] = {{"Working", "Do not switch off."}, {"L\344uft", "Bitte nicht ausschalten."}},
      [WRITTEN] = {{"Installed", " runs once the camera", "has been switched off and on.", "Later"},
                   {"Eingebaut", " l\344uft erst, wenn die", "Kamera neu gestartet ist.", "Sp\344ter"}},
      [NOT_WRITTEN] = {{"Error 000", "Please leave the camera on", "and try again.", "Try again"},
                       {"Fehler 000", "Bitte Kamera anlassen und", "noch einmal versuchen.", "Noch einmal"}},
  };
  static ROOMY char z[80];
  const int s = update_state, de = german();
  if (s < OFFERED || s > NOT_WRITTEN) return;
  if (seen != update_offers) {
    seen = update_offers;
    seen_at = clock_ms();
  }
  screen720 = 1;
  register_images();
  fixed_page(PAGE_UPDATE);
  El* m = copy(TEXT_TEMPLATE);
  m->a48 = 4;
  draw(box(m, 0, 0, OUR_W, 480, 0, 100));
  m->a48 = 2;
  const char* const* t = PAGES[s][de];
  char* end = add(z, t[0]);
  if (s == NOT_WRITTEN)
    for (u32 e = update_error, i = 1; i < 4; i++, e /= 10) end[-(int)i] = '0' + e % 10;
  brand(m, MARGIN);
  write_text(m, z, MARGIN, 98, 42, s == WRITTEN ? GOLD : BRIGHT, 0, 0);
  if (s == OFFERED && update_from != update_to)
    add_version(add(add_version(add(z, de ? "Von " : "From "), update_from), de ? " auf " : " to "), update_to);
  else if (s == WRITTEN) add(z, de ? "Jetzt aus- und einschalten" : "Now switch off and on");  // what is still to be done
  else add_what(z, update_name, update_to);
  fit_text(m, store_text(z), MARGIN, 156, 32, OUR_W - 2 * MARGIN, BRIGHT, 0, 0);
  if (s == WRITTEN) add(add_what(z, update_name, update_to), t[1]);
  if (t[1]) line(m, s == WRITTEN ? z : t[1], 212, 28, NORMAL);
  if (t[2]) line(m, t[2], 246, 28, NORMAL);
  if (s == WRITING) {
    const int w = OUR_W - 2 * MARGIN;
    draw(box(m, MARGIN, 330, w, 2, BACKGROUND, 100));
    draw(box(m, MARGIN, 330, bar(w), 2, GOLD, 100));
  }
  if (t[3])
    write_text(m, t[3], MARGIN + write_text(m, "MENU/OK", MARGIN, 330, 28, GOLD, 0, 0) + 24, 330, 28, BRIGHT, 0, 0);
  if (t[3] && s != WRITTEN)
    write_text(m, de ? "Sp\344ter" : "Later", MARGIN + write_text(m, "BACK", MARGIN, 374, 28, MUTED, 0, 0) + 24, 374,
               28, NORMAL, 0, 0);
  screen720 = 0;
}
// The version beside the mark on the start page. A new one that was put in runs only after the camera was switched off
// and on, and who has not read that on its page sees it here
static u32 version_text(void) {
  static ROOMY char z[32];
  if (update_state != WRITTEN && update_state != SEEN) return store_text(INTERFACE_VERSION);
  add(add_version(z, update_to), german() ? " nach Neustart" : " after restart");
  return store_text(z);
}
static void put_off(void) {
  if (update_state == NOT_WRITTEN) update_away = 1;
  else update_state = update_state == WRITTEN ? SEEN : LATER;
  draw_again();
}
// 1 = the key was meant for the page. Shutter half and fully down and playback take the page away: whoever takes a
// photo or looks at one does not want it. If writing has failed, only BACK does: the camera has to stay on. Writing
// begins when MENU/OK is let go: until then the page can change. A key that was on its way to the menu when the page
// came does nothing; only who has had the page in sight can agree to it.
#define IN_SIGHT_MS 700
static int update_key(u32 event) {
  static u32 taken;    // pressed on the page: letting it go is meant for the page, too
  static u32 ignored;  // the same for shutter and playback, one bit each
  const u32 key = event & ~0xc00u, kind = event & 0xc00;
  const int s = update_state;
  if (key == SWITCH_KEY) {  // switched off before MENU/OK was let go: nothing is written any more
    if (kind == 0x800 && s == WRITING) update_state = OFFERED;
    return 0;
  }
  if (kind) {
    if (key < 11 && ignored >> key & 1) {
      if (kind == 0x800) ignored &= ~(1u << key);
      return 1;
    }
    const int mine = key == taken;
    if (mine && kind == 0x800) {
      taken = 0;
      if (key == 1 && s == WRITING) {  // not while the camera goes off, and it stays on for as long as writing takes
        awake();
        if (SWITCHED_OFF) update_state = OFFERED;
        else write_update();
        draw_again();
      }
    }
    return mine;
  }
  if (!update_open()) return 0;
  if (s == WRITING) return 1;
  if (key == 7 || key == 8 || key == 10) {
    if (s == NOT_WRITTEN) {
      ignored |= 1u << key;
      return 1;
    }
    put_off();
    return 0;
  }
  // MENU/OK, BACK, DRIVE, Fn, dials, Q and joystick; those with 0x2000 have a function of the photographer's choice.
  // Whatever else comes is news of the camera itself.
  if (key != 1 && key != BACK && key != 18 && key != 34 && (key < 37 || key > 71) && !(key & 0x2000)) return 0;
  taken = key;
  if (s == OFFERED && (seen != update_offers || clock_ms() - seen_at < IN_SIGHT_MS)) return 1;
  if (key == BACK || (key == 1 && s == WRITTEN)) {
    put_off();
  } else if (key == 1) {
    update_done = 0;
    update_state = WRITING;
    draw_again();
  }
  return 1;
}
