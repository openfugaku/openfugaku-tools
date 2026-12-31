// The list of the movie settings: what is recorded on the card on the left, what goes out over HDMI on the right.
#pragma once
#include "sliders.h"
#define MOVIE_LIST 0x1db6190
#define IS_MOVIE_LIST(a)                                                                                               \
  (OPEN_PAGE == MOVIE_LIST && MENU_OPEN &&                                                                             \
   (((a) >= 0x658bc00 && (a) < 0x6591d00) || ((a) >= 0x689d000 && (a) < 0x68a4000) ||                                  \
    ((a) >= 0x6916000 && (a) < 0x691b000) || ((a) >= 0x66aec00 && (a) < 0x66af000)))
#define MOVIE_WIDTH 258
static El* movie_list(El* e, int x, int y) {
  static int films;  // the firmware draws the name of the film twice
  const int right = x >= 320, left = right ? RIGHT - MOVIE_WIDTH : LEFT, end = left + MOVIE_WIDTH,
            top = y < 168   ? 148
                  : y < 328 ? y - 11
                  : y < 384 ? 326
                            : 378;  // the rows, recording has three lines
  const u32 b = e->image & 0xffffff, c = !rgb(e) ? BRIGHT : locked(rgb(e)) ? DIM : NORMAL;
  text_glow = 0;
  if (b == 0x919) {
    films = 0;
    return box(e, 0, 0, 640, 480, 0, 100);
  }
  if (e->type == 14 && b >= 0x925 && b <= 0x930)  // the selected row
    return box(e, left - 17, y == 168 ? 201 : top + 1, 4, y == 168 ? 95 : 26, GOLD, 100);
  if (y > 440 || e->type == 14) return 0;
  if (e->type == 15) {
    const u32 id = read_text(e);
    if (!id || x == 58 || x == 378) return 0;  // the name of the film comes with its symbol
    if (y == 14) page_title(e, id);
    else if (y == 70) draw(text_element(e, id, left, 104, S_FIELD, MUTED, 0, 0));
    else fit_text(e, id, left, top, S_HEAD, MOVIE_WIDTH, c, 0, 0);
    return 0;
  }
  if (b == 0x922 || b == 0x923) {
    const int on = b == 0x922;
    write_text(e, german() ? &"nicht verbunden"[on * 6] : &"not connected"[on * 4], end, 104, S_FIELD, on ? VALUE : DIM,
               1, 0);
    return 0;
  }
  const int film = b >= 0x597 && b <= 0x5aa;
  if (film && films >> right & 1) return 0;
  films |= film << right;
  const u32 id = film ? film_name((int)b - 0x597) : number_name(b);
  if (!id) return 0;
  if (y == 175) return text_element(e, id, end, 104, S_FIELD, MUTED, 1, 0);  // the card
  x -= right ? 334 : 14;  // size, frame rate, and for slow motion the frame rate at which it plays
  return text_element(e, id,
                      left + (x < 50    ? 0
                              : x < 150 ? 118
                                        : 190),
                      top, S_HEAD,
                      x < 150       ? c
                      : c == NORMAL ? VALUE
                                    : c,
                      0, 0);
}
