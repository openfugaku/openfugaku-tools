// Where the place and the size of the focus area are chosen, over the live picture. The firmware draws its points as
// little boxes (images.py has dots for them) and the frame as four bright green bars with four triangles, through the
// same function as the pages in grid.h. Here it is the frame of the live view (frames.h): a fine line, rounded corners,
// the calm green, and open angles for the directions it can go.
#pragma once
#include "toolkit.h"
#define FOCUS_AREA(scene) ((scene) - 250u < 16)  // 256 from the live view, 258 from the menu
#define FRAME_BAR 0xff001031
#define FIRST_TRIANGLE 0xff000f7f  // down, left, right, up
#define FOCUS_POINTS 0xff000449
#define CALM_GREEN 0x70df80  // like calm[0] in frames.h
// In the space of the firmware, which turns with the camera
static void area_part(El* k) {
  own_space[k - pool] = 0;
  if (k->type != 13) k->zx = across(0);
  k->a10 = k->a14 = 0;
  k->a48 = 18;  // behind the keys, in front of the points
  draw(k);
}
static void area_icon(u32 code, int x, int y, int size) {
  area_part(icon_element(TEXT_TEMPLATE, code, x, y, size, CALM_GREEN));
}
static int focus_area(int x, int y, int w, int h, u32 id) {  // 1 = the firmware draws it
  enum { THICK = 3, LINE = 2, RADIUS = 9, CORNER = 30, ANGLE = 24 };
  // The middle of an angle, from the corner of the field that the firmware keeps for its triangle
  static const u8 middle[4][2] = {{7, 9}, {4, 9}, {12, 9}, {7, 4}};
  static int lower;  // the upper bar comes first, then the lower one, then those at the sides
  const u32 triangle = id - FIRST_TRIANGLE;
  if (triangle > 3 && (id != FRAME_BAR || (w != THICK && h != THICK))) return 1;
  text_mute = text_glow = text_bold = fadable = 0;
  if (triangle < 4) {
    area_icon(ICON_DOWN + triangle, x + middle[triangle][0] - ANGLE / 2, y + middle[triangle][1] - ANGLE / 2, ANGLE);
  } else if (w > h) {
    const int top = lower ? y + h - CORNER : y;
    area_part(box(TEXT_TEMPLATE, x + RADIUS, lower ? y + h - LINE : y, w - 2 * RADIUS, LINE, CALM_GREEN, 100));
    area_icon(ICON_CORNER + 2u * (u32)lower, x, top, CORNER);
    area_icon(ICON_CORNER + 2u * (u32)lower + 1, x + w - CORNER, top, CORNER);
    lower = 1;
  } else {
    const int cut = RADIUS - THICK;  // the bars at the sides stand between the other two
    area_part(box(TEXT_TEMPLATE, lower < 2 ? x : x + w - LINE, y + cut, LINE, h - 2 * cut, CALM_GREEN, 100));
    lower = lower == 1 ? 2 : 0;
  }
  return 0;
}
