// The page of the installing card (README.md): puts the interface and its start without dials and without a card into
// the camera's flash, or switches that start off again. Nothing is written before MENU/OK has been pressed twice. The
// starter has put the interface, FUREZ.BIN, at two places in RAM; the first copy with the right sum is used.
// Of the flash that the camera needs to start, only bits are cleared, in blank space and in one instruction. Nothing
// there is ever erased, and that instruction comes last.
#include "../brand.h"
static u32 clock_ms(void) {
  u64 t, f;
  __asm__ volatile("mrs %0,cntvct_el0" : "=r"(t));
  __asm__ volatile("mrs %0,cntfrq_el0" : "=r"(f));
  return (u32)(t / ((u32)f >= 1000000 ? (u32)f / 1000 : 9660));
}  // ms; cntfrq_el0 is not set on the camera, the counter runs at 9.66 MHz
int splash_on = 1;
static int backdrop_new(void) { return 1; }
void send_key(u32*);
__asm__(".section .rodata.parts,\"a\"\n.balign 256\n.global parts_block,parts_block_end,parts_stub,parts_stub_end\n"
        "parts_block: .incbin \"" PARTS "/block.bin\"\nparts_block_end:\n.balign 256\n"
        "parts_stub: .incbin \"" PARTS "/stub.bin\"\nparts_stub_end:\n.balign 256\n.text\n");
extern const u8 parts_block[], parts_block_end[], parts_stub[], parts_stub_end[];
#define FLASH 0xf0000000ul
// From cards.py: HOOK, the instruction in Fujifilm's setup that changes from OLD_WORD to NEW_WORD; TAIL, the blank last
// 1 KB of the setup, with our STUB; BLOCK, what the stub starts; STORE, the interface in the blank last 128 KB of the
// partition that the setup is in; and the checksums.
#define flash_read ((int (*)(void*, u64, u32, u32))0x149eff8)
#define flash_program ((int (*)(u64, const void*, u32, u32))0x149e5a8)
#define take ((int (*)(u32, int))0x15e82a8)
#define give ((int (*)(u32))0x15e8308)
#define power ((int (*)(u32, u32))0x14c9e3c)
#define clock_get ((int (*)(u32, u32*))0x14ca52c)
#define clock_set ((int (*)(u32, u32))0x14ca484)
#define write_enable ((int (*)(u32))0x14a0260)
#define program_mode ((int (*)(u32))0x149f604)
#define transfer ((int (*)(u64, const void*, u32, u32, u32, u32))0x149cdc0)
#define wait_ready ((int (*)(u32, u32, const void*))0x149d490)
#define W32(a) (*(volatile u32*)(u64)(a))
#define W64(a) (*(volatile u64*)(u64)(a))
static u32 page[64] __attribute__((aligned(256))), back[128] __attribute__((aligned(256))),
    sector[1024] __attribute__((aligned(256)));
enum { FRESH = 1, LIVE, UNKNOWN_SETUP };                // LIVE: a start of ours is switched on
static u32 state, busy, error, sum, chip, asked, done;  // done: 2 installed, 3 removed in this start
static u32 store, ready;  // store: 0 blank, 1 something else, 2 our interface; ready: everything is in place
static const u8* const copies[] = {(const u8*)COPY0, (const u8*)COPY1};
static const u8* payload;
// Versions, 0x10106 = 1.1.6: the interface on the card, and the one in the flash (0 = unknown)
static u32 offered = VERSION, inside;
// And their names, which lie behind the program; "" if the file does not say one
static char offered_name[NAME_SIZE + 1] = "FUREZ", inside_name[NAME_SIZE + 1];
#define NAME_WORDS (2 + NAME_SIZE / 4)
static u32 behind;  // bytes of the name in FUREZ.BIN
static u32 store_bytes(void) { return 16 + ((const u32*)payload)[1] + behind; }
// One page, clearing bits only: never erases. Every address that is not ours is refused.
static int program_page(u32 at) {
  if ((at & 255) || !((at >= BLOCK && at < BLOCK + (u32)(parts_block_end - parts_block)) ||
                      (at >= STORE && at < STORE + store_bytes()) || at == 0x2c300 || at == 0x2c400 || at == 0x2c500))
    return 90;
  if (take(0x88, -1)) return 91;
  int e = 92;
  if (W32(0x2237c08) == 0x77666555) {
    u32 c = 0;
    power(0x1e, 0);
    int slow = !clock_get(0x21, &c) && c == 0x101;
    if (slow) clock_set(0x21, 0x102);
    e = write_enable(0)                            ? 93
        : program_mode(0)                          ? 94
        : transfer(FLASH + at, page, 256, 1, 1, 0) ? 95
        : wait_ready(0, 0, (const void*)0x1e0194c) ? 96
                                                   : 0;
    if (slow) clock_set(0x21, 0x101);
    power(0x1e, 0x17);
    W32(0x2237c0c) = 0;
  }
  give(0x88);
  return e;
}
static int get(u32 at, u32 bytes) {
  for (u32 i = 0; i < bytes / 4; i++) back[i] = 0x5a5a5a5a;
  return flash_read(back, FLASH + at, bytes, 1);
}
// CRC-32 of the setup in the flash; plain = without our hook and our stub, so as Fujifilm ships it
static u32 checksum(u32 from, u32 to, int plain) {
  u32 c = ~0u;
  for (; from < to; from += 512) {
    if (get(from, 512)) return 0;
    for (u32 i = 0; i < 128 && plain; i++)
      if (from + 4 * i == HOOK) back[i] = OLD_WORD;
      else if (from + 4 * i >= TAIL) back[i] = ~0u;
    for (u32 i = 0; i < 512; i++) {
      c ^= ((u8*)back)[i];
      for (int k = 0; k < 8; k++) c = c >> 1 ^ (0xedb88320u & -(c & 1));
    }
  }
  return ~c;
}
#define SETUP 0x800, 0x2c800
// One of our bytes: the interface, the block or the stub; blank around them
static u8 byte(u32 at) {
  if (at >= STORE) return at < STORE + store_bytes() ? payload[at - STORE] : 255;
  if (at >= BLOCK) return at < BLOCK + (u32)(parts_block_end - parts_block) ? parts_block[at - BLOCK] : 255;
  return at >= STUB && at < STUB + (u32)(parts_stub_end - parts_stub) ? parts_stub[at - STUB] : 255;
}
static void fill(u32 at) {
  for (u32 i = 0; i < 256; i++) ((u8*)page)[i] = byte(at + i);
}
// 1 the page is there, 0 it can be written by clearing bits (blank or half written), -1 something else, -2 not readable
static int holds(u32 at) {
  int same = 1, free = 1;
  fill(at);
  for (int r = 0; r < 2; r++) {
    if (get(at, 256)) return -2;
    for (int i = 0; i < 64; i++) same &= back[i] == page[i], free &= !(page[i] & ~back[i]);
  }
  return same ? 1 : free ? 0 : -1;
}
static int all_there(u32 from, u32 bytes) {
  for (u32 at = from; at < from + bytes; at += 256)
    if (holds(at) != 1) return 0;
  return 1;
}
#define BLOCK_BYTES ((u32)(parts_block_end - parts_block))
#define STUB_THERE all_there(TAIL, 1024)
static u32 word_at(u32 at) { return get(at & ~255u, 256) ? 0 : back[(at & 255) / 4]; }
// The interface in RAM is complete, by the sum that the start on the camera forms, too.
static int payload_good(void) {
  const u32* p = (const u32*)payload;
  if (p[0] != 0x315a5546 || p[4] != 0x44534d46 || !p[1] || p[1] > COPY_SIZE - 16 || p[1] & 3) return 0;
  u32 c = 0;
  for (u32 i = 0; i < p[1] / 4; i++) c = (c >> 1 | c << 31) + p[4 + i];
  return c == p[2];
}
// From 1.1.6 on, FUREZ.BIN says its version in the fourth word of its head. Before that only its sum tells.
static u32 version_of(const u32* head) {
  static const u32 SUMS[] = {0x686083fb, 0x2b38b4b7, 0xa5f08594, 0x6d644b45, 0x55f21d62};  // 1.1.1 to 1.1.5
  if (head[0] != 0x315a5546) return 0;
  for (u32 i = 0; i < 5; i++)
    if (!head[3] && head[2] == SUMS[i]) return 0x10101 + i;
  return head[3];
}
// The name of the program with this sum and version. What stands there counts only if it is that program's and can be
// shown. The versions of FUREZ before 1.1.10 did not have it.
static int read_name(char* z, const u32* w, u32 total, u32 version) {
  const u8* c = (const u8*)(w + 2);
  int i = 0, good = w[0] == NAME_MARK && w[1] == total;
  for (; good && i < NAME_SIZE && c[i]; i++) {
    good = c[i] >= ' ' && (c[i] < 0x7f || c[i] > 0xa0);
    z[i] = c[i];
  }
  z[good ? i : 0] = 0;
  if (good && i) return 1;
  for (i = 0; version > 0x10100 && version < 0x1010a && i < 6; i++) z[i] = "FUREZ"[i];
  return 0;
}
// Looks for FUREZ.BIN in RAM and reads what it says about itself
static int offer(void) {
  for (int i = 0; i < 2; i++) {
    payload = copies[i];
    if (!payload_good()) continue;
    const u32* p = (const u32*)payload;
    u32 room = COPY_SIZE - 16 - p[1];
    static const u32 none[NAME_WORDS];
    offered = version_of(p);
    behind = 4 * NAME_WORDS;
    if (!read_name(offered_name, room < behind ? none : p + 4 + p[1] / 4, p[2], offered)) behind = 0;
    return 1;
  }
  payload = 0;
  return 0;
}
static void look_inside(void) {
  u32 w[NAME_WORDS] = {0}, size, total;
  inside = 0, inside_name[0] = 0;
  if (get(STORE, 256) || !(inside = version_of(back))) return;
  size = back[1], total = back[2];
  if (!(size & 3) && size < 0x20000 - 16 - sizeof w)
    for (u32 i = 0; i < NAME_WORDS; i++) w[i] = word_at(STORE + 16 + size + 4 * i);
  read_name(inside_name, w, total, inside);
}
static int same_name(void) {
  int i = 0;
  while (offered_name[i] && offered_name[i] == inside_name[i]) i++;
  return offered_name[i] == inside_name[i];
}
static u32 look(void) {
  u64 r = W64(0x1e01950);
  if (W32(0xef5c0)) return 101;
  if (r < 0x1e02000 || r > 0x1e02200) return 102;
  chip = W32(r);
  u64 g = W64(r + 8);
  if (W32(g + 0x24) != 0x1000 || W32(g + 0x28) != 256 || W64(g + 0x30) != FLASH) return 103;
  if (checksum(0, 0x800, 0) != HEAD_SUM) return 104;
  if (!offer()) return 106;
  look_inside();
  sum = checksum(SETUP, 0);
  u32 word = word_at(HOOK);
  int h = holds(STORE), fits = !(NEW_WORD & ~word) && !(word & ~OLD_WORD) && checksum(SETUP, 1) == STOCK_SUM;
  for (u32 at = TAIL; at < TAIL + 1024; at += 256) fits &= holds(at) >= 0;
  store = all_there(STORE, store_bytes()) ? 2 : h == 0 ? 0 : 1;
  state = !fits ? UNKNOWN_SETUP : word == NEW_WORD && word_at(BLOCK) == *(const u32*)parts_block ? LIVE : FRESH;
  ready = state == LIVE && store == 2 && STUB_THERE && all_there(BLOCK, BLOCK_BYTES);
  return 0;
}
static u32 put(u32 at) {
  int h = holds(at), e;
  if (h == 1) return 0;
  if (h < 0) return 1;
  if ((e = program_page(at))) return e;
  return holds(at) == 1 ? 0 : 2;
}
// 4 KB of the block or the interface. Pages that only need bits cleared are programmed one by one; only if something
// else is in the way does the firmware's own routine erase and rewrite these 4 KB.
static u32 unit(u32 at) {
  int other = 0;
  u32 e;
  if ((at & 4095) || !((at >= BLOCK && at < BLOCK + BLOCK_BYTES) || (at >= STORE && at < STORE + store_bytes())))
    return 90;
  for (u32 i = 0; i < 4096; i += 256) {
    int h = holds(at + i);
    if (h == -2) return 91;
    other |= h < 0;
  }
  if (other) {
    for (u32 i = 0; i < 4096; i++) ((u8*)sector)[i] = byte(at + i);
    if (flash_program(FLASH + at, sector, 4096, 1)) return 92;
  } else {
    for (u32 i = 0; i < 4096; i += 256)
      if (at + i < STORE ? at + i < BLOCK + BLOCK_BYTES : at + i < STORE + store_bytes())
        if ((e = put(at + i))) return e;
  }
  return all_there(at, 4096) ? 0 : 93;
}
static u32 units(u32 from, u32 bytes) {  // from the end, so that the head with its mark comes last
  u32 e;
  for (u32 at = (from + bytes - 1) & ~4095u; at >= from; at -= 4096)
    if ((e = unit(at))) return e;
  return 0;
}
// Clears the bits that word at has and value lacks, nothing else
static u32 clear(u32 at, u32 value) {
  u32 e;
  if (value & ~word_at(at)) return 3;
  for (int i = 0; i < 64; i++) page[i] = ~0u;
  page[(at & 255) / 4] = value;
  if ((e = program_page(at & ~255u))) return e;
  return word_at(at) == value ? 0 : 4;
}
// The interface first. Then the block: its mark goes first and comes back last, so that a camera that loses power in
// between starts as Fujifilm made it. Then the stub and, last of all, the hook, if they are not there yet.
static u32 everything(void) {
  u32 e;
  if (!payload_good()) return 297;
  if ((e = units(STORE, store_bytes()))) return 200 + e;
  if (!all_there(STORE, store_bytes())) return 299;
  if (!payload_good()) return 298;  // still the same bytes in RAM
  if (!all_there(BLOCK, BLOCK_BYTES)) {
    u32 mark = word_at(BLOCK);
    if (~mark && mark && (e = clear(BLOCK, 0))) return 300 + e;
    if ((e = units(BLOCK, BLOCK_BYTES))) return 300 + e;
  }
  if ((e = put(0x2c500)) || (e = put(0x2c400))) return 400 + e;
  if (!STUB_THERE || !all_there(BLOCK, BLOCK_BYTES) || checksum(SETUP, 1) != STOCK_SUM) return 405;
  if (word_at(HOOK) != NEW_WORD && (e = clear(HOOK, NEW_WORD))) return 600 + e;
  return checksum(SETUP, 0) == INSTALLED_SUM ? 0 : 406;
}
// Without its mark the stub ignores the block, and the camera starts as Fujifilm made it. One write, nothing erased.
static u32 remove(void) {
  u32 e = clear(BLOCK, 0);
  return e ? 500 + e : 0;
}
void key(u32* m) {
  u32 ev = m[0], t = ev & ~0xc00u, kind = ev & 0xc00;
  if (!splash_on || (t != 1 && (t < 38 || t > 71))) {
    send_key(m);
    return;
  }
  if (kind || busy) return;
  busy = 1;
  if (error || done) {
    if (t == 1) splash_on = 0;
  } else if (!state) {
    if (t == 1) error = look();
  } else if (t == 64 && state == LIVE) {
    asked = !asked;
  } else if (t == 1 && asked) {
    if (!(error = remove())) done = 3;
  } else if (t == 1 && !ready && state != UNKNOWN_SETUP) {
    if (!(error = everything())) done = 2;
  } else if (t == 1) {
    splash_on = 0;
  }
  if (done || error) sum = checksum(SETUP, 0);
  busy = 0;
}
static int line(El* m, const char* s, int y, int h, u32 c) { return write_text(m, s, MARGIN, y, h, c, 0, 0); }
static void hex(char* z, u32 v, int n) {
  while (n--) {
    z[n] = "0123456789abcdef"[v & 15];
    v >>= 4;
  }
}
static int german(void) {
  const u16* x = TEXT(0x613, 0);
  return x && base_char(x[0]) == 'S' && base_char(x[1]) == 'C';
}  // SCHLIESSEN / EXIT
enum {
  START,
  NAMELESS,
  READY,
  UPDATE,
  REPLACE,
  IN_PLACE,
  UNKNOWN,
  ASK,
  WORKING,
  IS_INSTALLED,
  IS_REMOVED,
  FAILED,
  NO_FILE
};
static const char* const PAGES[][2][5] = {
    // state (% = the name on the card), two lines, what MENU/OK does, what the joystick does
    [START] = {{"Install %", "First this only checks", "the camera's memory.", "Check"},
               {"% einbauen", "Pr\374ft zuerst nur", "den Speicher der Kamera.", "Pr\374fen"}},
    [NAMELESS] = {{"Install this file", "First this only checks", "the camera's memory.", "Check"},
                  {"Diese Datei einbauen", "Pr\374ft zuerst nur", "den Speicher der Kamera.", "Pr\374fen"}},
    [READY] = {{"Ready", "Writes into the camera's memory.", "Is the battery full?", "Install"},
               {"Bereit", "Schreibt in den Speicher", "der Kamera. Akku voll?", "Einbauen"}},
    [UPDATE] = {{"Ready to update", "Writes into the camera's memory.", "Is the battery full?", "Update", "Remove"},
                {"Bereit zum Aktualisieren", "Schreibt in den Speicher", "der Kamera. Akku voll?", "Aktualisieren",
                 "Ausbauen"}},
    [REPLACE] = {{"Ready to replace", "Writes into the camera's memory.", "Is the battery full?", "Replace", "Remove"},
                 {"Bereit zum Ersetzen", "Schreibt in den Speicher", "der Kamera. Akku voll?", "Ersetzen", "Ausbauen"}},
    [IN_PLACE] = {{"Everything is in place", "Starts without the dials", "and without a card.", "On to the camera",
                   "Remove"},
                  {"Alles eingebaut", "Startet ohne R\344der", "und ohne Karte.", "Weiter zur Kamera", "Ausbauen"}},
    [UNKNOWN] = {{"Unknown state", "Please take a photo of this.", 0, "On to the camera"},
                 {"Unbekannter Zustand", "Bitte ein Foto davon machen.", 0, "Weiter zur Kamera"}},
    [ASK] = {{"Remove it again?", "The camera then starts", "as Fujifilm made it.", "Remove", "Back"},
             {"Wieder ausbauen?", "Die Kamera startet danach", "wie von Fuji.", "Ausbauen", "Zur\374ck"}},
    [WORKING] = {{"Working", "Do not switch off."}, {"L\344uft", "Bitte nicht ausschalten."}},
    [IS_INSTALLED] = {{"Installed", "Switch off, take out the card,", "refit the battery, switch on."},
                      {"Eingebaut", "Ausschalten. Karte herausnehmen,", "Akku kurz raus, normal starten."}},
    [IS_REMOVED] = {{"Removed", "The camera starts as Fujifilm", "made it."},
                    {"Ausgebaut", "Die Kamera startet wieder", "wie von Fuji."}},
    [FAILED] = {{"Error 000", "Please take a photo of this.", 0, "On to the camera"},
                {"Fehler 000", "Bitte ein Foto davon machen.", 0, "Weiter zur Kamera"}},
    [NO_FILE] = {{"Error 000", "The file FUREZ.BIN on the card", "is missing or damaged.", "On to the camera"},
                 {"Fehler 000", "Die Datei FUREZ.BIN fehlt auf", "der Karte oder ist kaputt.", "Weiter zur Kamera"}},
};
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
// A key as a drawn button with its name on it, and beside it what it does: MENU/OK, or pushing the joystick down
static void button(El* m, int joystick, const char* does, int y) {
  u32 c = joystick ? NORMAL : 0;
  draw(image(m, joystick ? IMAGE_KEY_LINE : IMAGE_KEY, MARGIN, y, 156, 40, joystick ? QUIET : GOLD));
  if (joystick) draw(image(m, IMAGE_DOWN, MARGIN + 124, y + 16, 14, 9, c));
  draw(text_element(m, store_text(joystick ? "Joystick" : "MENU/OK"), MARGIN + (joystick ? 66 : 78), y + 7, 24, c, 2,
                    0));
  write_text(m, does, MARGIN + 176, y + 4, 30, joystick ? NORMAL : BRIGHT, 0, 0);
}
static int offer_read;
static void show(El* m) {
  static char z[80];
  if (!offer_read) offer(), offer_read = 1;
  int de = german(), at = error == 106             ? NO_FILE
                          : error                  ? FAILED
                          : busy                   ? WORKING
                          : done == 2              ? IS_INSTALLED
                          : done == 3              ? IS_REMOVED
                          : asked                  ? ASK
                          : !state                 ? *offered_name ? START : NAMELESS
                          : ready                  ? IN_PLACE
                          : state == UNKNOWN_SETUP ? UNKNOWN
                          : state == FRESH         ? READY
                          : inside && !same_name() ? REPLACE
                                                   : UPDATE;
  const char* const* s = PAGES[at][de];
  char* t = z;
  for (const char* c = s[0]; *c; c++) {
    if (*c == '%') {
      t = add(t, offered_name);
    } else if (error && *c == '0') {
      *t++ = '0' + error / 100 % 10, *t++ = '0' + error / 10 % 10, *t++ = '0' + error % 10;
      break;
    } else {
      *t++ = *c;
    }
  }
  *t = 0;
  brand(m, MARGIN);
  // Gold is the key to press, or the result once there is none
  fit_text(m, store_text(z), MARGIN, 98, 42, OUR_W - 2 * MARGIN, at == IS_INSTALLED || at == IS_REMOVED ? GOLD : BRIGHT,
           0, 0);
  // Below it what this is about: the version alone if the title has the name, or the step to another version
  int now = at == IN_PLACE || at == ASK, step = at == UPDATE && inside && inside != offered;
  z[0] = 0;
  if (step) add_version(add(add_version(add(z, de ? "Von " : "From "), inside), de ? " auf " : " to "), offered);
  else if (at != IS_REMOVED && at != NO_FILE)
    add_what(z, at == START ? "" : now ? inside_name : offered_name, now ? inside : offered);
  if (z[0]) fit_text(m, store_text(z), MARGIN, 156, 32, OUR_W - 2 * MARGIN, BRIGHT, 0, 0);
  int y = z[0] ? 212 : 164;
  if (s[1]) line(m, s[1], y, 28, NORMAL);
  if (s[2]) line(m, s[2], y + 34, 28, NORMAL);
  if (s[3]) button(m, 0, s[3], 304);
  if (s[4]) button(m, 1, s[4], 354);
  if (chip) {
    static char numbers[] = "Chip 000000   Setup 00000000";
    hex(numbers + 5, chip, 6), hex(numbers + 20, sum, 8);
    line(m, numbers, 416, 18, MUTED);
    if (error) return;
    // What lies in the camera's memory, whether it is the same build, and whether the camera starts it
    int new = done == 2, there = new || inside;
    int x = MARGIN + line(m, de ? "Im Speicher: " : "In the memory: ", 440, 18, MUTED);
    if (there) add_what(z, new ? offered_name : inside_name, new ? offered : inside);
    else add(z, store ? de ? "unbekannte Daten" : "unknown data" : de ? "nichts" : "nothing");
    x += write_text(m, z, x, 440, 18, MUTED, 0, 0);
    if (there && (done == 3 || (!new && state != LIVE)))
      write_text(m, de ? " (ausgeschaltet)" : " (switched off)", x, 440, 18, MUTED, 0, 0);
    else if (there && !new && store == 1 && inside == offered && same_name())
      write_text(m, de ? " (andere Fassung)" : " (another build)", x, 440, 18, MUTED, 0, 0);
  }
}
// Our pictures take the places of others while the page is shown; after it the firmware has its own back
static void pictures(int ours) {
  static ImageEntry stock[IMAGES];
  for (u32 i = 0; i < IMAGES; i++) {
    ImageEntry* t = &((ImageEntry*)0x68d2c8)[OURS[i].id];
    int is = t->p == (u64)OURS[i].p;
    if (ours && !is) {
      stock[i] = *t;
      register_image(i);
    } else if (!ours && is) {
      *t = stock[i];
    }
  }
}
El* interface(El* e, u64 lr) {
  static u32 anchor, since;
  (void)lr;
  if (!splash_on) {
    pictures(0);
    return e;
  }
  text_mute = 0;
  u32 ms = clock_ms();
  if ((u32)(u64)e == anchor || !anchor || ms - since > 150) {
    anchor = (u32)(u64)e;
    screen720 = 1;
    static El ground;  // what all others are copied from; it must outlast the 16 places of copy()
    El* m = &ground;
    for (int i = 0; i < 26; i++) ((u32*)m)[i] = ((u32*)e)[i];
    pictures(1);
    m->a48 = 4;
    draw(box(m, 0, 0, OUR_W, 480, 0, 100));
    m->a48 = 1;
    show(m);
    screen720 = 0;
  }
  since = (u32)(u64)e == anchor ? ms : since;
  if (e->type == 16 || e->type == 17) return 0;
  El* u = copy(e);
  u32 b = u->image & 0xffffff;
  if (u->type == 14 || ((u->image >> 24) == 0xff && b)) {
    if (b < 0x1200 && (!u->w || !u->h)) {
      u->w = *(u16*)(u64)(0x68d2c8 + 16 * b);
      u->h = *(u16*)(u64)(0x68d2ca + 16 * b);
    }
    u->type = 13;
    u->image = 0xff000000;
    u->zx = u->zy = 0;
  }
  u->op = u->op2 = u->op3 = 0;
  u->a64 = 0;
  text_mute = 1;
  draw_raw(u);
  text_mute = 0;
  return 0;
}
