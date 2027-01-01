// A new interface for the X-E5 1.12. interface() gets every element before it is drawn and returns the (changed)
// element, or 0 to drop it. key() gets every key before the firmware sees it.
#include "toolkit.h"
#include "values.h"
#include "photo.h"
#include "info.h"
#include "quick.h"
#include "playback.h"
// ms, in steps of 10: the ticks of the camera's kernel. Not cntvct_el0: every core has its own, and on the camera they
// are 27 s apart. Keys and drawing run on different cores, so the time that one kept meant nothing to the other
static u32 clock_ms(void) { return *(volatile u32*)0xa1720 * 10; }
// A time to remember. Never 0, which means none, and never ahead of the clock: a difference would be huge then
static u32 stamp(void) { return (clock_ms() - 1) | 1; }
#ifdef LOG_KEYS
// log from 0xf40e80: a counter, then 31 pairs {entry, time in ms}
static void log_key(u32 v) {
  volatile u32* p = (volatile u32*)0xf40e80;
  u32 i = p[0]++ % 31;
  p[2 + 2 * i] = v;
  p[3 + 2 * i] = clock_ms();
}
#define LOG_START(m) log_key(0xb0000 | ((m) & 0xffff))
#else
#define log_key(v)
#endif
#include "film.h"
#include "fade.h"
#include "simple.h"
#include "start.h"
#include "bye.h"
#include "busy.h"
#include "frames.h"
void send_key(u32*);
static u32 main_page, sub_page, foreign;  // last drawn: main page, sub page; elements of other screens since then
static int queued;
static u32 expected;  // LEFT was sent to get from the first list to the start page, time in ms
static u8 queue[6];   // keys that wait for the start page or for the list behind it
static void press(u32), arrived(void), reopen(void);
static int second_part(void);
static u32 opening;  // MENU was pressed, time in ms: the menu always opens with the start page, even if the firmware
                     // remembers a sub page
static u32 back_at, switching;  // switching: BACK was sent to close the menu for the other one
static u32 way;                 // on the way to an entry of Net (open_in_net()): time it opened
static void lead(void);
static int waiting(void) { return expected && clock_ms() - expected < 3000; }
// The light stays where it was when the menu was closed, even if no list was open then: the firmware opens the last
// list. Another menu (movie, playback, simple) begins with the category of the firmware.
static int other_menu(void) {
  static int last;
  const int menu = 1 | playing << 1 | movie << 2 | simple << 3, other = menu != last;
  last = menu;
  return other;
}
static int quiet;            // quiet: do not show the remembered sub page
static int window, in_tabs;  // choice window open; category column active
static s16 py[8];
static int pz, pz_alt = 1, sheet;  // page dots
static int in_playback;            // 1 = playback menu
static int last_tab = 6;           // last category that can be selected ("My" is locked while it is empty)
static int browsed;                // another category was chosen on the start page
static u32 shown;                  // the category that is lit there in the picture
static int crossing;               // on the way to the other part of the menu (enter())
static void put_cursor(void) {
  if (MENU_OPEN && at_categories() && !crossing) OPEN_ROW = (u32)category;
}
static El *chosen, *front;
static int base_there;  // selected row of the page; first element of the choice window
// categories
static const char* const TAB_NAMES[2][2][8] = {
    {{"Bild", "Fokus", "Foto", "Blitz", "Film", "Setup", "Netz", "Mein"},
     {"Image", "Focus", "Photo", "Flash", "Movie", "Setup", "Network", "My"}},
    {{"Film", "Bild", "Fokus", "Ton", "TC", "Setup", "Netz", "Mein"},
     {"Movie", "Image", "Focus", "Audio", "TC", "Setup", "Network", "My"}}};
static const u16 TAB_IMAGES[2][8] = {{0x2c9, 0x2ca, 0x2cb, 0x2cc, 0x1d3, 0x2cf, 0x2d0, 0x2d1},
                                     {0x1d3, 0x2c9, 0x2ca, 0x2cd, 0x2ce, 0x2cf, 0x2d0, 0x2d1}};  // photo, movie mode
// playback menu: only three categories
static const char* const PLAYBACK_NAMES[2][3] = {{"Wiedergabe", "Setup", "Netzwerk"}, {"Playback", "Setup", "Network"}};
static const u16 PLAYBACK_IMAGES[3] = {0x2d3, 0x2cf, 0x2d0};

static int tab_language, tab_count;  // number of visible categories ("My" only when it has entries)
static const char* tab_name(int i, int sp) { return simple ? SIMPLE_NAMES[i][sp] : TAB_NAMES[movie][sp][i]; }
static const char* tab_text(int i) { return in_playback ? PLAYBACK_NAMES[tab_language][i] : tab_name(i, tab_language); }
static int german(void) {
  const u16* x = TEXT(0x613, 0);
  return x && base_char(x[0]) == 'S' && base_char(x[1]) == 'C';
}  // SCHLIESSEN / EXIT / SALIR
// CAPITALS -> normal capitalization
static const char KEEP[] =
    " RGB ATOMOS GMT MM DD YY AELAFL AF MF AF-S AF-C RAW TIFF JPEG HEIF ISO AE AWB WB USB HDMI LED EVF LCD DR TTL ND "
    "BKT "
    "HDR IBIS OIS SD PC AI F-LOG WI-FI ID NR EV TV EXIF GPS FS FX LUT FTP CL CH HD WLAN SSID WPS IP IR AEL AFL "
    "AF-ON OK XLR DSF FUJI XF GF FP EF ES MS MOV NP-W QR OS IEEE WA MP AAC DPOF DNS FTPS SFTP HTTP HTTPS GB HQ HLG "
    "HSS IPTC LPCM LAN SSD WEP WPA TKIP GOP LT AC SW CW CCW DHCP DCI DIS ";
static int upper(u32 c) { return (c >= 'A' && c <= 'Z') || (c >= 0xc0 && c <= 0xde && c != 0xd7); }
static int digit(u32 c) { return c >= '0' && c <= '9'; }
static int is_part(u32 c) { return upper(c) || c == '-'; }
// Small words and verbs stay lower case in German titles, but for those that are nouns or begin a sentence in a text of
// the firmware (test_interface.py names them)
static const char SMALL[] =
    " D DER DIE DAS DES DEM DEN EIN EINE EINEN EINER EINEM UND ODER MIT OHNE BEI BEIM IM IN INS ZU ZUM ZUR VON VOM AUS "
    "AUF F\334R NACH VOR \334BER UNTER DURCH ALS AN AM BIS WIRD WERDEN IST SIND KANN K\326NNEN SOLL SOLLEN NICHT WENN "
    "WELCHE WELCHER WELCHES ALLE ALLEN ZUGEWIESEN INDIVIDUELL GESPEICHERT ERSTELLT ERSTELLEN VERWENDET SPEICHERN "
    "AUSW\304HLEN W\304HLEN "
    "VERRIEGELN EINSTELLEN \304NDERN DR\334CKEN ANZEIGEN ZUWEISEN DREHEN VERSCHIEBEN KOPIEREN SCH\334TZEN REGISTRIEREN "
    "HINZUF\334GEN ENTFERNEN ZUR\334CKSETZEN ZUR\334CKSTZ \334BERPR\334FEN VERBINDEN STARTEN WEICH ERH\326HEN "
    "BEARBEITEN ENTSCHEIDEN UM SCHALTEN "
    "SORTIEREN EINGESCHALTET AUSGESCHALTET ERHALTEN VOLLST\304NDIG GELADENE PASST AUTOMATISCH GEW\304HLT VERF\334GBAR "
    "ERKENNT NUR "
    "GEGEN\334BER K\334RZESTE EXTERNEM EINGEBEN L\326SCHEN SENDEN HALTEN BEGINNEN SCANNEN HERUNTERZULADEN "
    "WIEDER LANGE NEUES VOLL SICH BEVOR ERREICHT ABGESCHALTET N\304HERT FESTHALTEN AUSZUFAHREN TRENNEN BEREIT BEENDET "
    "VERBUNDEN KOMPATIBEL INITIALISIERT \334BERTRAGEN AUSGESCH "
    "HOCH NIEDRIG DIESER H\326HER SEIN MAX M\326GLICH AUSF\334HRBAR ABGESCHLOSSEN VERWENDEN AUSSCHALTEN PR\334FEN "
    "KEINE ZUR\334CKS LADEN UNTERBROCHEN L\304UFT ERNEUT FESTLEGEN G\334LTIGEN AUSW GESCH\334TZT WARTEN TRAUEN "
    "ANGEORDNET GEFUNDEN ABBRECHEN AUSGEW\304HLT INTERNES EXTERNES AUFNEHMEN EMPFOHLEN FEHLGESCHLAGEN ETWAS "
    "LANGSAMER DAUERT DURCHF\334HRBAR SCHNELL SCHWACH KOMPATIBLEM VERWENDBAR \326FFNEN STARK AKTUALISIEREN "
    "AKTIVIEREN DEAKTIVIERT LANGSAM DIESE DIESES ARBEITET DASS NEUE EINLEGEN SCHNELLER R\334CKSETZEN GEDR\334CKT "
    "KOMMUNIZIEREN FORMATIERT SCHALTET BLEIBT DAUERN VORHANDEN ANGEWENDET MEHR PASSENDES WURDE BESCH\304DIGT NEUSTE "
    "BEREITS INSTALLIERT ANGEBRACHT GESP GLEICHZEITIG EINRICHTEN SUCHEN VIELE UMGESTELLT HOHE EINGESTELLT BESTEHEN "
    "STORNIEREN EINES NOCH GELADEN ERMITTELT ABH\304NGIG LIEGT MEISTEN GEHT ENTSPRICHT GEL\326SCHT BEENDEN "
    "W\304HREND VERWERFEN TRAT BEGRENZEN GEHEN FORTSETZEN K\334RZER DRUCKT BEST\304TIGEN BEGRENZTE ZUSCHNEIDBAR "
    "MANUELL VERL\304NGERN GETRENNT GE\304NDERT ERFORDERLICH ANGESCHLOSSEN SOFORT AKTUALISIERT FORMATIEREN "
    "AUSF\334HREN UNTEN NEUER NEUEM MUSS AUCH GESPERRT ABER WENIGER WEITER AKTIVIERT BEGRENZT ZUR\334CK "
    "AUFGEZEICHNET BEGINNT HERUNTERGELADEN ABGEBROCHEN DIESEN MEHREREN AKTUELLE KORREKT VERSUCHEN EINF\334GEN "
    "EMPFANGEN ERREICHEN GEEIGNET AB GIBT WIRKLICH W\304HLBAR GESTELLT BLINKT GESUCHT MAXIMAL SECHS GESENDET "
    "\334BERSCHRITTEN ANPASSEN SICHERSTELLEN WIEDERHOLEN DIREKT HERSTELLEN BEIGEF\334GT NIEMALS DANN NOCHMALS WANN "
    "N\304CHSTE ANDEREN BESTEHENDEN AUSLASSEN ENTL\304DT FUNKTIONIERT NEUESTE K\326NNTE DAUERHAFT DARAUF JEDEM "
    "ANWENDEN BEIBEHALTEN DURCHF\334HREN LANGES UNBEDINGT ANZIEHEN BEST\304TIGT AKTIVEN STEHT AKTIV GEL\326ST "
    "KONVERTIEREN ANDEREM ERST VORHANDENE FALLS VORBEREITET VERBUNDENEM BEAUFTRAGT AKTUELL EXISTIERT HOCHGEFAHREN "
    "UNG\334LTIG \334BERNOMMEN AUFTRAGEN ZUS\304TZLICH VERL\304NGERT STOPPEN AUFGEZEICHNETE GEWECHSELT UMSCHALTEN "
    "DARGESTELLT EINMAL BEFINDEN AUSGESETZT PLANEN ERINNERN ANGEGEBENEN BENACHRICHTIGEN JEDES ";
static int in_list(const char* p, const u16* z, int l) {
  while (*p) {
    const char* q = ++p;
    int j = 0;
    while (*p && *p != ' ') {
      if (j < l && (u32)(u8)*p == base_char(z[j])) j++;
      else if (j <= l) j = l + 1;
      p++;
    }
    if (j == l && p - q == l) return 1;
  }
  return 0;
}
static int only_symbol(const u16* s) {
  for (int i = 0; s[i]; i++)
    if (s[i] != ' ' && s[i] != 0xe120 && !(s[i] >= 0xf000 && s[i] < 0xf900)) return 0;
  return 1;
}
// Plain words for a German menu text (german_text in names.json, found by the checksum of the text): new length, 0 =
// not in the list
static int plain_german(u16* z, int l) {
  u32 sum = 0, key = 0;
  for (int j = 0; j < l; j++) sum = (sum ^ base_char(z[j])) * 0x1000193;
  sum >>= 8;
  const char* p = GERMAN_TEXT;
  for (const u8* k = GERMAN_KEYS; (key += k[0] | k[1] << 8 | k[2] << 16) < sum; k += 3)
    while (*p++ != '\n');
  if (key != sum) return 0;
  for (l = 0; *p != '\n';) z[l++] = (u8)*p++;
  z[l] = 0;
  return l;
}
// New slot with the text in normal capitalization; unknown symbols are dropped, film symbols outside "Film" become a
// suffix
static u32 capitalize(const u16* s, int title, int sentence) {
  int i = 0;
  while (i < 66 && s[i]) i++;
  if (i > 65 || !i || (only_symbol(s) && !symbol_name(s[0]))) return 0;
  u32 id = slot();
  if (i > 30) {  // a long one takes two slots, one behind the other
    if (id == LAST_SLOT) id = slot();
    slot();
  }
  u16* z = slot_text(id);
  int l = 0, film_symbol = 0, max = i > 30 ? 64 : 32;
  for (int j = 0; j < i; j++) {
    u32 c = s[j];
    const char* w = symbol_name(c);
    if (w) {
      if (l && z[l - 1] != ' ' && z[l - 1] != 0xe120 && upper(base_char(z[l - 1]))) z[l++] = ' ';
      for (; *w && l < max;) z[l++] = (u8)*w++;
      continue;
    }
    if (c >= 0xf000 && c < 0xf900) {
      film_symbol |= c == 0xf179;
      continue;
    }
    if ((l && (c == ' ' || c == 0xe120) && (z[l - 1] == ' ' || z[l - 1] == 0xe120)) ||
        (!l && c == '-' && upper(base_char(s[j + 1]))))
      continue;
    if (!l && (c == ' ' || c == 0xe120 || c == '/' || c == 0xe12f || c == 0x3000)) continue;
    if (c == '(' && l && l < max - 1 && (upper(base_char(z[l - 1])) || digit(base_char(z[l - 1])))) z[l++] = ' ';
    if (l < max) z[l++] = c;
  }
  while (l && (z[l - 1] == ' ' || z[l - 1] == 0xe120 || z[l - 1] == 0x3000)) l--;
  z[l] = 0;
  i = l;
  if (i == 1 && !sentence) return id;
  if ((z[0] == 'F' || z[0] == 'N') && (i == 1 || (z[1] == '+' && i < 12))) {
    u16 r[12];
    int k = 0, q = 0;
    for (int j = 2; j < i; j++) r[q++] = z[j];  // image quality: F -> Fine, F+RAW -> Fine + RAW
    for (const char* w = z[0] == 'F' ? german() ? "Fein" : "Fine" : "Normal"; *w;) z[k++] = (u8)*w++;
    if (q) {
      z[k++] = ' ';
      z[k++] = '+';
      z[k++] = ' ';
      for (int j = 0; j < q; j++) z[k++] = r[j];
    }
    z[k] = 0;
    return id;
  }
  int first = sentence && !digit(base_char(z[0])), plain = title ? plain_german(z, i) : 0;
  if (plain) i = plain;
  for (int a = plain; a < i;) {
    if (!upper(base_char(z[a]))) {
      if (sentence != 2 && a > 4 && (base_char(z[a]) == '.' || base_char(z[a]) == '?' || base_char(z[a]) == '!') &&
          (z[a + 1] == ' ' || z[a + 1] == 0xe120))
        first = 1;
      a++;
      continue;
    }
    int b = a;
    while (b < i && is_part(base_char(z[b]))) b++;
    int g = in_list(KEEP, z + a, b - a);
    l = b - a;
    g |= (l == 1 && a > 0 && (i - a < 3 || z[a - 1] == '+' || digit(base_char(z[a - 1])))) ||
         (l == 2 && base_char(z[a]) == 'I' && base_char(z[a + 1]) == 'S' && base_char(z[b + 1]) == 'M');  // IS mode
    {
      u32 f = b < i ? base_char(z[b]) : 0;
      if ((f >= 'a' && f <= 'z') || (l == 1 && (f == ':' || digit(f) || (f == '.' && base_char(z[b + 1]) == '2'))))
        g = 1;
    }  // already in mixed case (Fn, Bluetooth), a colour (R:0 B:0) or H.264
    if (!g && title && !first && in_list(SMALL, z + a, l)) {
      for (int j = a; j < b; j++)
        if (upper(base_char(z[j]))) z[j] += 32;
    } else if (!g)
      for (int m = a; m < b;) {
        int t = m;
        while (t < b && base_char(z[t]) != '-') t++;                // parts between hyphens
        if ((t - m > 1 || l == 1) && !in_list(KEEP, z + m, t - m))  // AE-L
          for (int j = m; j < t; j++)
            if (upper(base_char(z[j])) && !(j == m && (title || (first && m == a)))) z[j] += 32;
        m = t + 1;
      }
    first = 0;
    a = b;
  }
  for (int a = 1; title && a + 2 < i; a++)
    if ((base_char(z[a - 1]) | 0x20) == 0xf6 && base_char(z[a]) == 's' && base_char(z[a + 1]) == 's' &&
        base_char(z[a + 2]) == 'e') {
      z[a] = 0xdf;
      for (int j = a + 1; j < i; j++) z[j] = z[j + 1];
      i--;
    }  // Grösse -> Größe
  if (title && i > 4 && base_char(z[i - 1]) == 's' && base_char(z[i - 2]) == 's' && base_char(z[i - 3]) == 'o' &&
      base_char(z[i - 4]) == 'r') {
    z[i - 2] = 0xdf;
    z[--i] = 0;
  }  // Gross -> Groß
  for (int a = 1; title && a + 2 < i; a++)
    if ((base_char(z[a - 1]) | 0x20) == 'e' && base_char(z[a]) == 'i' && base_char(z[a + 1]) == 's' &&
        base_char(z[a + 2]) == 's') {
      z[a + 1] = 0xdf;
      for (int j = a + 2; j < i; j++) z[j] = z[j + 1];
      i--;
    }  // Weiss -> Weiß
  if (film_symbol && !(movie && MENU_OPEN) && (category != 4 || in_playback) && i < max - 8)
    for (const char* w = title ? " (Film)" : " (Movie)"; *w;) {
      z[i++] = (u8)*w++;
      z[i] = 0;
    }
  return id;
}
static El* text(El* e, u32 c) {  // e is already a copy
  color(e, c);
  if ((e->type == 80 || e->type == 15) && e->a10 == 0 && e->image && e->image < 0x1379 && LINES(e->image) <= 1) {
    const u16* s = TEXT(e->image, 0);
    u32 id = s ? capitalize(s, german(), 1) : 0;
    if (id) {
      e->type = 15;
      e->image = id;
    }
  }
  return e;
}
static int fact_row(int y) { return y >= 60 && y <= 440; }
#include "list.h"
// Long texts (descriptions, questions): wrapped here in normal capitalization; returns the number of lines
static int wrap(El* e, int x, int y, int width, int h, int step, u32 c, int anchor) {
  const char* hint = 0;
  for (const Hint* p = HINTS[!german()]; p->text; p++)
    if (p->text == e->image) hint = p->words;
  static ROOMY u16 all_caps[400], z[72];
  if (e->a10 || !e->image || e->image >= 0x1379) return 0;
  int rows = LINES(e->image), t = 0;
  if (rows < 1) rows = 1;
  while (hint && *hint) all_caps[t++] = (u8)*hint++;
  for (int i = 0; i < rows && i < 8 && !hint; i++) {
    const u16* q = TEXT(e->image, i);
    if (!q) break;
    if (anchor != 2 && t && base_char(all_caps[t - 1]) == '-') t -= (base_char(*q) & 0x60) == 0x60;  // a divided word
    else if (t) all_caps[t++] = anchor == 2 ? '\n' : ' ';
    while (*q && t < 398) all_caps[t++] = *q++;
  }
  all_caps[t] = 0;
  const u16* s = all_caps;
  wrapped_width = 0;
  int n = 0, sentence = 1, max = width * 20 / (9 * h);
  if (max > 50) max = 50;  // the firmware does not draw longer lines

  while (*s) {
    int l = 0;
    while (s[l] && s[l] != '\n' && l <= max) l++;
    if (l > max) {
      int k = max;
      while (k > 8 && s[k] != ' ' && s[k] != 0xe120) k--;
      l = k > 8 ? k : max;
    }
    for (int i = 0; i < l; i++) z[i] = s[i];
    z[l] = 0;
    u32 id = l ? capitalize(z, german(), sentence) : 0;
    if (id) {
      int b = text_width(slot_text(id), h, 0);
      if (b > wrapped_width) wrapped_width = b;
      if (step) draw(text_element(e, id, x, y + n * step, h, c, anchor, 0));
      n++;
      sentence = base_char(z[l - 1]) == '.' || base_char(z[l - 1]) == '?';
    }
    s += l;
    while (*s == '\n' || *s == ' ' || *s == 0xe120) s++;
  }
  return n;
}
static void page_dots(El* e) {
  if (pz_alt < 2) return;
  int x0 = 320 - (pz_alt * 20 - 11) / 2;
  for (int i = 0; i < pz_alt; i++) dot(e, x0 + i * 20, 456, 9, i == sheet ? GOLD : DIM);
}
// A new page begins (its title was drawn)
static u32 title;  // id of the page: checksum of its title
static void new_page(void) {
  list_clear();
  front = 0;
  base_there = 0;
  chosen = 0;
  title = 0;
}
static void page_title(El* m, u32 id) {  // 0 = the same once more
  static u32 last;
  headed = 1;
  if (!id) id = last;
  last = id;
  if (id) {
    title = 0x10000;
    for (const u16* q = slot_text(id); *q;) title = title * 31 + *q++;
  }
  if (id && (m->type == 13 || text_width(slot_text(id), S_TITLE, 0)))  // a C place: also with letters that Geist lacks
    fit_text(m, id, EDGE - 2, Y_TITLE, S_TITLE, RIGHT - EDGE, BRIGHT, 0, 0);
  else if (id) draw(camera_text(m, EDGE, Y_TITLE + 8, BRIGHT));
}
// On the way into and out of the settings of C1 to C7 the firmware changes the page first and what it draws second: one
// picture has the title of another page and no rows
static int between_pages(int is_main) {
  for (int i = 0; i < 11; i++)
    if (rows[i].n) return 0;
  return OPEN_PAGE && (PAGE(OPEN_PAGE)->kind == 0) != is_main;
}
static void finish_list(int is_main) {
  if (painted) return;
  if (is_main && start && !front) {
    painted = 1;
    return;
  }
  if (!front && between_pages(is_main)) {
    left_out = stamp();
    return;
  }
  main_list = is_main;
  u32 page = is_main && !front ? PAGE_MAIN | (u32)category | (u32)sheet << 4 : title | 1u << 31;
  paint_list(page);
  if (!quiet) fade(page);
}  // The list is complete: draw it and fade in new pages
static void name_row(El* e, int y) {
  base_there = 1;
  if (rgb(e) == 0 && !is_blank(e)) chosen = e;
  if (front) {
    if (rgb(e) == 0) page_title(front, read_text(e));
    return;
  }
  add_name(e, y);
}
// Choice window: a calm page of its own. The setting is the title, the choices are below; a gold dot at the
// left edge shows the current value
static int open_window(El* e) {
  if (front) return 0;
  front = e;
  list_clear();
  choices = 1;
  draw(box(e, 0, 0, 640, 480, 0, 100));
  if (chosen) page_title(e, read_text(chosen));
  return 0;
}
// Element of the open window with another text
static El* front_text(El* e) {
  El* k = copy(front);
  k->type = 15;
  k->image = e->image;
  k->a10 = e->a10;
  return k;
}
// The place of a custom setting: the firmware draws its number as a symbol, C1 to C7. Here it is written, with the
// name of the place behind it
#define IS_PLACE(e) ((e)->type == 13 && ((e)->image & 0xffffff) - 0xb1 < 7)
static int place_number;  // from 1
static int editing;       // the menu shows the settings of this place, 0 = those of the camera
static u32 place_text(const char* before, const char* after, u32 name) {
  char t[32];
  int i = 0;
  while (*before) t[i++] = *before++;
  t[i++] = 'C';
  t[i++] = (char)('0' + place_number);
  while (*after) t[i++] = *after++;
  t[i] = 0;
  u32 id = store_text(t);
  if (name) append(slot_text(id), i, slot_text(name));
  return id;
}
static u32 typed_name(El* e) {  // as it was typed; without a name of its own the one of the firmware
  const char* s = (const char*)plain_string(e);
  return s ? store_text(s) : read_text(e);
}
static El* window_part(El* e, int x, int y) {
  if (e->type == 13 && (e->image & 0xffffff) == 0) {
    if ((x == 270 || x == 276) && e->h == 42) {
      open_window(e);
      finish_list(0);
      return 0;
    }
    if (x == 270 && e->h == 34) {
      if (front) value_dot(front, row_of(y));
      return 0;
    }
    return 0;
  }
  Row* z = &rows[row_of(y)];
  if (x == 330) z->name = typed_name(e);  // name of a C place, read at once: the firmware has one buffer for all names
  if (x == 288) {
    const u32 typed = z->name;  // the signs follow after the last name
    open_window(e);
    if (!is_blank(e)) add_name(e, y);
    if (IS_PLACE(e) && typed) {
      place_number = e->image & 7;
      z->name = place_text("", "  ", typed);
    }
    return 0;
  }
  if (x == 535) {
    open_window(e);
    if (!is_blank(e)) add_value(e, y);
    return 0;
  }
  return 0;
}
// All other pages: bars behind text are dropped, the selection becomes the gold mark, text takes the colours of the
// interface. Over the live picture choice lists lie on dark glass.
static u32 dialog_at, frame_at, check_at, empty_at, column_at;
static int column_from, column_until;              // the wheel with numbers that is being turned (interval, bracketing)
static int dialog_lines;                           // lines of the question so far
#define QUESTION (headed ? TOP : 74)               // top of the question; most of these pages have no head
#define CHECK(y) ((y) + 32 - ((y) - 60) / 48 * 2)  // rows with check boxes: the firmware sets eight, 48 apart
#define ANSWER(y) (384 + ((y) - 366) * PITCH / 42)  // the firmware sets the answers 42 apart, the last one at 366
// Texts in windows: in the right width instead of stretched to 720, and not squeezed into a narrow field
static El* fitted(El* k) {
  if (k->zx == 0) k->zx = across(0);
  if (k->image < 0x13a0 || k->image >= 0x13e0) return k;
  int f = k->a28 & 0xffff, b = text_width(slot_text(k->image), k->sw, 0) + 6;
  if (f && b > f && b < 600) {
    if (k->a2c == 1) k->x -= (b - f) / 2;
    if (k->a2c == 2) k->x -= b - f;
    k->a28 = (k->a28 & 0xffff0000) | (u32)b;
  }
  return k;
}
// The gold mark of pages that the firmware sets itself
static El* page_mark(El* e, int y, int h) { return box(e, LEFT - 17, y, 4, h, GOLD, 100); }
static El* glass(El* e, int x, int y) { return box(e, x, y, e->w, e->h, 0, 72); }
#include "keyboard.h"
#include "sliders.h"
#include "grid.h"
#include "movie_list.h"
#include "update.h"
static El* general(El* e, int x, int y) {
  u32 b = e->image & 0xffffff, c = rgb(e);
  if ((u32)(u64)e - 0x6572700 < 0x600 && (x == 70 || x == 105)) {  // pairing: at the left margin like everything else
    El* k = copy(e);
    place(k, x -= 70 - EDGE, y);
    if (k->type == 15) k->a2c = 0;
    e = k;
  }
  if (y == 446 && (e->type == 13 ? e->w == 30 || e->w == 176 : e->sw == 0x18))
    return SCENE == SCENE_QUICK_MOVIE ? 0 : foot(e, x);
  if (dialog_at &&
      n - dialog_at < 40) {  // questions: title, question and answers one below the other at the left margin
    if (e->type == 13 && b == 0) {
      if (e->w == 6 && e->h == 42) return page_mark(e, ANSWER(y + 6) + 4, 27);
      if (e->w >= 190 && e->h >= 40) return 0;
    }
    const int empty = n - empty_at < 40;  // "Create new" for a place without settings: its number is the title
    static int target;                    // the place that a copy goes to; both signs come before the names
    if (IS_PLACE(e)) {
      *(y > 100 ? &target : &place_number) = b & 7;
      if (empty) page_title(e, place_text("", "", 0));
      return 0;
    }
    if (b == 0x69 && x == 82) return 0;  // arrow between them: it stands in the line of the target
    if (x == 122 && y < 200) {
      if (y > 100) place_number = target;
      const u32 id = place_text(y > 100 ? "> " : "", "  ", typed_name(e));
      if (y > 100) *slot_text(id) = 0x2192;
      if (!empty) fit_text(e, id, EDGE, QUESTION + 40 * dialog_lines++, S_VALUE, RIGHT - EDGE, BRIGHT, 0, 0);
      return 0;
    }
    if (e->type == 15 && y >= 270 && x == 260) {
      u32 id = read_text(e);
      if (id) return fit_text(e, id, LEFT, ANSWER(y), S_ROW, RIGHT - LEFT, c == 0 ? BRIGHT : MUTED, 0, 0), (El*)0;
    }
    if (e->type == 19 && y >= 60 && y < 300) {  // the paired device that is about to be deleted
      fit_text(e, device_name(e), EDGE, QUESTION + 40 * dialog_lines++, S_VALUE, RIGHT - EDGE, BRIGHT, 0, 0);
      return 0;
    }
    if (e->type == 15 && y >= 60 && y < 300) {
      int l = wrap(e, EDGE, QUESTION + 40 * dialog_lines, RIGHT - EDGE, S_VALUE, 40, dialog_lines ? VALUE : BRIGHT, 0);
      dialog_lines += l;
      if (l) return 0;
    }
  }
  if (e->type == 14 &&
      (b == 0x1f || b == 0x22b || b == 0x219 || b == 0x885 || b == 0x918 || (b >= 0x2a7 && b <= 0x2ac)) &&
      e->w == 640 && e->h == 480)
    return box(e, 0, 0, 640, 480, 0, 100);  // background of the menu pages
  // pages with check boxes (display settings): name on the left, On or Off on the right as in every other row
  if (e->type == 13 && (b == 0x191 || b == 0x192) && x == 103 && e->w == 30) {
    static const char* const W[4] = {"On", "Off", "An", "Aus"};
    check_at = n;
    write_text(e, W[german() * 2 + b - 0x191], RIGHT, CHECK(y) - 1, S_VALUE, c ? VALUE : GOLD, 1, 0);
    return 0;
  }
  if (n - check_at < 20 && x == 133 && e->type == 80) {
    u32 id = read_text(e);
    if (id) {
      fit_text(e, id, LEFT, CHECK(y) - 3, 33, RIGHT - LEFT - 70, c ? NORMAL : BRIGHT, 0, 0);
      return 0;
    }
  }
  if (e->type == 14 && (b == 0x1c2 || b == 0x1c3)) {
    if (b == 0x1c3) column_at = n, column_from = x, column_until = x + e->w;
    return 0;
  }
  if (e->type == 14 && (b == 0x1ce || b == 0x1cf)) return b == 0x1cf ? glass(e, x, y) : 0;  // wheel of the choice
  if (e->type == 13 && b == 0) {
    if (e->op == 0) return e;
    if (e->w == 6 && e->h == 42) return box(e, x - 1, y + 11, 3, 20, GOLD, 100);
    if (e->w == 20 && e->h == 36 && y == 12) return 0;  // colour blocks beside "Erase"
    if (e->w == 200 && e->h == 42) return 0;
    if (c == GOLD && n - column_at < 30) return 0;
    if (c == 0x8f897f && e->w >= 580 && e->h >= 100) return 0;  // bar behind the state of the pairing
    if (e->w == 240 && e->op == 0x3c) {
      frame_at = n;
      return glass(e, x, y);
    }
    if ((c == GOLD || c == 0xe10000) && ((e->w <= 6 && e->h >= 34 && e->h <= 60) || (e->w == 10 && e->h == 6)))
      return e->w == 10 ? box(e, x - 1, y - 9, 3, 24, GOLD, 100) : box(e, x - 6, y + 8, 3, e->h - 16, GOLD, 100);
    if ((c == GOLD || c == 0xb4b4b4) && e->w >= 60 && e->h >= 34 && e->h <= 60) return 0;               // selection bar
    if (c == 0xffffff && e->w >= 44 && e->h >= 34 && e->h <= 60) return x == 470 ? 0 : glass(e, x, y);  // white boxes
    if (e->w == 10 && (e->h == 480 || (e->h == 36 && x == 460))) return 0;  // rail of the wheel
    if ((e->w == 1 || e->w == 9) && e->h == 50) return 0;
    if (c == 0xe1be00 && e->w == 50 && e->h >= 42) return 0;  // box of the warning sign
    if (e->w == 8 && e->h == 2) return 0;
    if (c == 0 && e->w == 50 && e->h == 50) return box(e, x - 10, y, 70, 50, 0, 62);
    if (c == 0 && e->op >= 0x1e && e->op <= 0x3c && e->h >= 24 && e->h <= 60 && e->w >= 170)
      return 0;                                                                     // boxes behind title and footer
    if (x == 0 && e->w == 59 && e->h == 480) return box(e, 0, 0, 60, 480, 0, 100);  // strip of the drive modes
    if (x < 60 && e->w <= 50 && e->h == 480) return 0;                              // strip at the left
    return e;
  }
  if (e->type == 13 && b == 0xf5 && e->h == 42) {
    El* k = copy(e);
    color(k, GOLD);
    return k;
  }  // warning sign
  if ((e->type == 13 || e->type == 14) && b >= 0x8b7 && b <= 0x8b9) return 0;           // shadow beside the strip
  if (e->type == 13 && (b == 0x2f || b == 0xb0 || b == 0x1d6 || b == 0x1d7)) return 0;  // arrows, symbols of a wheel
  int turned = n - column_at < 40 && x >= column_from && x < column_until;  // in the wheel that is being turned
  if ((e->type == 80 || e->type == 13) && (e->image >> 24) == 0xff) {
    if (b == 0x8cd) return e;
    if (b == 0x234) {
      draw(box(e, x - 8, y - 8, e->w + 16, e->h + 16, BRIGHT, 100));
      return e;
    }  // QR codes: dark on light, or no phone reads them
    if (c == 0) {
      El* k = copy(e);
      color(k, GOLD);
      return k;
    }
    if (turned || c == 0xffffff || c == 0xdcdcdc) {
      El* k = copy(e);
      color(k, turned ? MUTED : NORMAL);
      return k;
    }
    return e;
  }
  if (e->type == 80 || e->type == 15 || e->type == 19 || e->type == 20) {
    u32 f = c == 0                                                             ? BRIGHT
            : c == 0xffffff || c == 0xdcdcdc || c == 0xb4b4b4 || c == 0xd9d5cc ? NORMAL
            : c == 0xa0a0a0 || c == 0x8c8c8c || c == 0x8f897f                  ? VALUE
            : locked(c)                                                        ? DIM
                                                                               : c;
    if (turned) f = c ? MUTED : GOLD;  // its number, and the next ones
    if (e->type != 19 && (((x == 90 || x == 100) && y == 15) || (x == 130 && y == 12) || e->image == 0x4ba)) {
      if (e->image == 0xd04) {
        empty_at = n;
        return 0;
      }
      if (e->image == 0x4ba) {  // focal length: its name in place of that of the lens
        e = copy(e);
        e->image--;
        draw(box(e, 0, 0, 640, 100, 0, 100));
      }
      u32 id = read_text(e);
      if (id) {
        page_title(e, id);
        return 0;
      }
    }
    if ((e->type == 15 || e->type == 80) && !e->a10 && (e->a28 & 0xffff) >= 300 && y > 30 && y < 400 &&
        e->image < 0x1379 && LINES(e->image) > 1 && wrap(e, x, y, (e->a28 & 0xffff) + 20, 28, 34, f, 0))
      return 0;  // hints with several lines
    El* k = copy(e);
    if ((u32)(u64)e >> 16 == 0x674) f = c == GOLD ? VALUE : f;  // mm
    if ((u32)(u64)e >> 16 == 0x673) {
      if (y < 70) {  // names of the wheels: clear of the title
        f = VALUE;
        place(k, c == GOLD ? x - 30 : x, y + 13);
      }
      if (e->type == 19 && y == 236) place(k, x, 231);  // h, m, s: on the line of the numbers
    }
    if (y == 448 && e->sw == 0x18 && e->type == 15) k->a2c = k->a30 = 0;  // footer: text right beside its symbol
    if ((x == 90 || x == 100) && y == 15 && e->sw == 0x1e) {
      f = BRIGHT;
      place(k, EDGE - 2, Y_TITLE);
      k->sw = k->sh = k->a40 = S_TITLE;
      k->zx = across(0);
    }
    if (e->type == 15 && y == 360 && x == 80) {
      u32 id = read_text(e);
      if (id) {
        fit_text(e, id, 320, 370, S_HEAD, 560, PHOTO_BRIGHT, 2, 0);
        return 0;
      }
    }  // hint below the question
    if (frame_at && n - frame_at < 14 && x == 250) {
      place(k, 234, y);
      k->a2c = 0;
    }  // choice in a window: left-aligned
    return fitted(text(k, f));
  }
  return e;
}
// Choosing entries for "My menu": every entry of the menu, eight on a page. The firmware writes in blue what can be
// added and puts a check mark behind the rest.
// The entries of a category are one list, and to its left the firmware keeps a column with the symbols of the
// categories. Here that is a page of its own before the entries, a list like any other.
static u32 entries_at;
static const u32 ENTRY_CATEGORIES[2] = {0x1a0cca8, 0x1a0ec98};  // photo, movie
static int entry_categories(u32 page) {                         // 1, 2 = page is one of them
  return page == ENTRY_CATEGORIES[0] ? 1 : page == ENTRY_CATEGORIES[1] ? 2 : 0;
}
static int entries_of(u32 page) { return page ? entry_categories((u32)(u64)PAGE(page)->parent) : 0; }
static u32 entry_category(int of_movie, int i) { return store_text(TAB_NAMES[of_movie][!german()][i]); }
// "Setup" has groups: the entries of "Display" are one page deeper, and the firmware draws them with other elements
static int in_group(u32 page) { return page && entries_of((u32)(u64)PAGE(page)->parent); }
static u32 entries_title(El* e) {
  const u32 open = OPEN_PAGE;
  const int of = entries_of(open);
  if (!of && !in_group(open)) return read_text(e);
  const Page* above = PAGE(open)->parent;
  int i = 0;
  while (i < 6 && (u32)(u64)above->items[i].page != open) i++;
  if (of) return entry_category(of - 1, i);
  El* k = copy(e);
  k->image = above->names[i].label ? above->names[i].label : above->names[i].inner_label;
  return read_text(k);
}
static El* entries(El* e, int x, int y) {
  static ROOMY El added;
  const u32 open = OPEN_PAGE;
  const int categories = entry_categories(open);
  text_glow = 0;
  fadable = 1;
  entries_at = n;
  if (y == 15) {
    if (x == 100 || x == 90) {
      new_page();
      choices = !categories;
      leads_on = categories;
      pz = 0;
      page_title(e, entries_title(e));
    }
    return 0;
  }
  if (e->type == 14) return box(e, 0, 0, 640, 480, 0, 100);
  if (categories) return 0;
  if (x == 120 || x == 103) name_row(e, y);
  El* named = rows[row_of(y)].n;
  if (x == 468 && named) {
    copy_to(&added, named);
    added.image = store_text(german() ? "Dabei" : "Added");
    add_value(&added, y);
  }
  return 0;
}
// "Add items" leads straight to the entries of a category, with the categories to the left. They come first: that one
// picture is left out, and LEFT is pressed.
static u32 from_page;  // page on which the last key was pressed
static int leave_out(void) {
  if (left_out && clock_ms() - left_out < 300) return 1;
  left_out = 0;
  const int i = from_page ? entries_of(OPEN_PAGE) : 0;
  if (!i || from_page != (u32)(u64)PAGE(ENTRY_CATEGORIES[i - 1])->parent) return 0;
  from_page = 0;
  left_out = stamp();
  press(66);
  return 1;
}
// The symbol of a category: a row with its name
static El* entry_symbol(El* e, int y) {
  const int i = (y - 6) / 54;
  if (e->type != 13 || !(e->image & 0xffffff) || y < 0 || i > 6) return 0;  // the last is "My" itself
  rows[i].n = e;
  rows[i].name = entry_category(entry_categories(OPEN_PAGE) - 1, i);
  if (e->w >= 50) selected = i;
  return 0;
}
// The dots for its pages, the mark at the selected row and the footer
static El* entries_rest(El* e, u32 a) {
  text_glow = 0;
  fadable = 1;
  if (e->w == 534 || e->w == 571 || (a < 0x66ae000 && entry_categories(OPEN_PAGE))) finish_list(0);
  return 0;
}
static El* shape(El* e) {
  u32 a = (u32)(u64)e;
  n++;
  register_images();
  text_bold = 0;
  screen720 = 0;
  text_glow = 1;
  fadable = 0;
  int x = e->x + e->x2, y = e->y + e->y2;
  u32 b = e->image & 0xffffff;
  if (e->image == FOCUS_POINTS) {
    El* k = copy(e);
    if (rgb(k) == 0x8f897f) color(k, NORMAL);
    return k;
  }
  if (!((a >= 0x6591ed8 && a < 0x659e400) || (a >= 0x67a0800 && a < 0x67aa000) || (a >= 0x6636000 && a < 0x6660000) ||
        (a >= 0x66af000 && a < 0x66b1000) || (a >= 0x668e000 && a < 0x6691000)))
    foreign++;  // categories, lists, symbols in the rows (FS1-FS3); anything else can be a window
  if (quiet && a >= 0x655f000 && a < 0x67a0000) {
    if (clock_ms() - opening < 1500) return 0;
    quiet = 0;
  }
  if (switching && !MENU_OPEN) reopen();
  // Focus area and zones, over the picture. On the monitor the digits of the aperture lie there too.
  if (a >= 0x68a6800 && a < 0x68a8000 && y == 446 && e->type) return foot(e, x);
  if (!MENU_OPEN && PHOTO_ELEMENT(a)) {
    main_page = sub_page = 0;
    if (a < 0x6811000) {
      if (fade_next == 14 || fade_next == 15) return 0;
      fadable = fade_running();
    } else fixed_page(PAGE_PHOTO);
    return photo(e, a, x, y);
  }  // back at the photo: the menu ends at once
  if (x == 469 && y == 15) {  // the C place in use
    if (b - 0x879 > 6) return 0;
    place_number = b & 7;
    return text_element(e, place_text("", "", 0), RIGHT, HEAD_TOP(S_HEAD), S_HEAD, MUTED, 1, 0);
  }
  if (x == 492 && y == 12) return 0;  // which lens: the page before says it
  if (e->type == 14 && b == 0x8ba && e->w == 640) {
    dialog_at = n;
    dialog_lines = 0;
    main_page = sub_page = 0;
    fixed_page(3);
    return box(e, 0, 0, 640, 480, 0, 100);
  }  // background of the questions
  if (a >= 0x67a5800 && a < 0x67a7000 && entry_categories(OPEN_PAGE)) return entry_symbol(e, y);
  if (a >= 0x67a3000 && a < 0x67aa000) {
    text_glow = 0;
    fadable = 1;  // category column of the main pages
    if (a == 0x67a7f80 || a == 0x67a7f18) {
      main_page = n;
      foreign = flash_at = 0;  // a list: its rows must not count as parts of the flash page
      in_tabs = (a == 0x67a7f18);
      log_key(0x90000 | in_tabs);
      if (in_tabs) switched = 0;
      quiet = 0;
      lead();
      if (opening) {
        opening = 0;
        expected = in_tabs ? 0 : stamp();
        if (expected) press(66);
        else if (other_menu() && OPEN_ROW < 8) category = (int)OPEN_ROW;
      }
      if (in_tabs) put_cursor();  // from a list the firmware may come back to another category
      start = in_tabs || waiting();
      const int ahead = in_tabs && entering && loads;
      if (start && !quiet) {
        fade(ahead ? PAGE_OPENS : PAGE_START);
        if (!ahead) start_head(e);
      }
      pz_alt = pz ? pz : 1;
      pz = 0;
      if (simple) last_tab = SIMPLE_TABS - 1;
      else if (last_tab == SIMPLE_TABS - 1) last_tab = 6;
      tab_language = !german();
      tab_count = last_tab + 1;
      return 0;
    }
    if (window || !main_page || n - main_page > 40) return 0;
    if (e->type == 13 && b >= 0x1d3 && b <= 0x2d3) {  // symbol of a category: an icon of the start page, or the title
      in_playback = a >= 0x67a9400;
      int i = 0, z = in_playback ? 3 : 8;
      while (i < z && b != (in_playback ? PLAYBACK_IMAGES[i] : TAB_IMAGES[movie][i])) i++;
      if (i == z || (simple && !in_playback && i >= SIMPLE_TABS)) return 0;  // the column goes by position
      int active = e->w >= 50, off = locked(rgb(e)), last = i == (simple && !in_playback ? SIMPLE_TABS : z) - 1;
      if (last && (in_playback || !simple)) last_tab = off ? z - 2 : z - 1;
      if (active && !(off && !simple)) {
        log_key(0xa0000 | i);
        if (!in_tabs) {
          browsed = crossing = 0;
          if (!waiting() || other_menu()) category = i;
        }
        arrived();
      }
      if (start && last) {  // all at once: only now it is certain which one is selected
        shown = (u32)category;
        tab_count = last_tab + 1;
        if (opens(fade_next)) page_title(e, store_text(tab_text(category)));
        for (int k = 0; k < tab_count && !opens(fade_next); k++)
          start_icon(e, k, tab_count,
                     in_playback            ? PLAYBACK_IMAGES[k]
                     : simple && k == SETUP ? 0x2cf
                                            : TAB_IMAGES[movie][k],
                     store_text(tab_text(k)), category);
      } else if (active && !start) {
        fadable = !was(opens);  // then it is there already
        page_title(e, editing ? place_text("", "  ", store_text(tab_text(i))) : store_text(tab_text(i)));
      }
      return 0;
    }
    if (e->w == 8 && e->h == 8) {
      if (pz < 8) py[pz++] = y;
      return 0;
    }
    if (e->w == 16 && e->h == 16) {
      int d = 999;
      for (int i = 0; i < pz; i++) {
        int q = py[i] - y;
        if (q < 0) q = -q;
        if (q < d) {
          d = q;
          sheet = i;
        }
      }
      pz_alt = pz ? pz : 1;
      if (!start) page_dots(e);
      return 0;
    }
    return 0;
  }
  if (a >= 0x67a0800 && a < 0x67a1c00) {
    if (a == 0x67a0948 || a == 0x67a09b0) {
      sub_page = n;
      main_page = entries_at = 0;
      if (opening && clock_ms() - opening < 5000) {
        if (!quiet || clock_ms() - back_at > 400) {
          opening = back_at = stamp();
          press(66);
          wait(90);
        }
        quiet = 1;
        El* k = box(e, 0, 0, 640, 480, 0, 100);
        k->a48 = (k->a48 & ~0xffu) | 13;
        return k;
      }
      quiet = 0;
    }
    return 0;
  }  // narrow column of the sub pages
  if (a >= 0x6628e00 && a < 0x6629100) return 0;  // curtain that slides in when a sub page opens
  if ((a >= 0x6758700 && a < 0x675ac00) || (a >= 0x6584d00 && a < 0x6585c00) || (a >= 0x6582e00 && a < 0x6583000) ||
      (a >= 0x657f600 && a < 0x6580900) || (a >= 0x6754100 && a < 0x6755180)) {  // headphones, microphone
    main_page = sub_page = 0;
    fixed_page(19);
    return level(e, x, y);
  }
  if ((a >= 0x656e100 && a < 0x656e400) || (a >= 0x677b400 && a < 0x677e000) || (a >= 0x66a6600 && a < 0x66a6c00) ||
      (a >= 0x6658700 && a < 0x66589c0)) {
    main_page = sub_page = 0;
    fixed_page(21);
    return tracking(e, x, y);
  }
  if (addresses_at && n - addresses_at < 12 && a >= 0x66aaf00 && a < 0x66ab800) return 0;  // OK CLOSE
  if (a >= 0x677ad00 && a < 0x677b300) {
    main_page = sub_page = 0;
    fixed_page(25);
    return addresses(e, x, y);
  }
  if (a >= 0x6576c00 && a < 0x6578400) {  // warning before an update: only its words
    if (e->type == 15) wrap(e, EDGE, TOP, RIGHT - EDGE, S_VALUE, 40, BRIGHT, 0);
    return 0;
  }
  if (keyboard_open() && !IS_PLACE(e) &&
      ((a >= 0x66b1200 && a < 0x66b6d00) || (a >= 0x67aa000 && a < 0x67be000 && y >= 60) ||
       (n - keys_at < 20 && ((a >= 0x6655000 && a < 0x6656000) || (a >= 0x66a6000 && a < 0x66a6600))))) {
    main_page = sub_page = 0;
    return keyboard(e, x, y);
  }
  if (a >= 0x66b6b00 && a < 0x66b7800) return 0;  // large displays: sketch of the picture with its fields
  if (a >= 0x6729100 && a < 0x672e200) {
    main_page = sub_page = 0;
    fixed_page(22);
    return date_and_time(e, x, y);
  }
  if (film_page_on() && a >= 0x66a1a00 && a < 0x66a2000)
    return 0;  // footer in movie mode and of the colour temperature
  if (film_page_on() && a >= 0x66a5b00 && a < 0x66a5e00) {  // footer of the white balance: only what OK leads to
    El* k = x < 180 || e->w == 176 ? 0 : foot(e, x);
    if (k) color(k, FAINT);
    return k;
  }
  if ((a >= 0x6585f00 && a < 0x6586300) || (a >= 0x669f000 && a < 0x66a1c00) ||
      (a >= 0x6690000 && a < 0x669f000 && flash_on()) || (a >= 0x6758300 && a < 0x6758400) ||
      (flash_on() && ((a >= 0x6655c00 && a < 0x6656600) || (a >= 0x66aca00 && a < 0x66ace00)))) {
    main_page = sub_page = 0;
    fixed_page(23);
    return flash(e, x, y);
  }
  if (IS_MOVIE_LIST(a)) {
    main_page = sub_page = 0;
    fixed_page(30);
    return movie_list(e, x, y);
  }
  if (a >= 0x6743400 && a < 0x6746000) {
    main_page = sub_page = 0;
    fixed_page(8);
    return movie_format(e, x, y);
  }
  if ((a >= 0x6586600 && a < 0x6586800) || (mapping_at && n - mapping_at < 20 && a >= 0x66a1c00 && a < 0x66a2000)) {
    main_page = sub_page = 0;
    fixed_page(20);
    return pixel_mapping(e, x, y);
  }
  if ((a >= 0x6765800 && a < 0x6768400) ||  // the entries of "Display" have elements of their own
      (((a >= 0x6768400 && a < 0x6769000) || (a >= 0x6722000 && a < 0x6725000)) && in_group(OPEN_PAGE))) {
    main_page = sub_page = 0;
    return entries(e, x, y);
  }
  if (entries_at && n - entries_at < 40 &&
      ((a >= 0x6655000 && a < 0x6656600) || (a >= 0x67a1c00 && a < 0x67a3000) || (a >= 0x66acf00 && a < 0x66ae000)))
    return entries_rest(e, a);
  int in_main = main_page && n - main_page < 120, in_sub = sub_page && n - sub_page < 120 && sub_page > main_page,
      in_my_menu = a >= 0x6769000 && a < 0x6773000;
  if (a >= 0x6591ed8 && a < 0x659e400) {
    text_glow = 0;                                  // main pages
    if (a == 0x6592488 || (x == 140 && y == 15)) {  // the second is the name of a custom setting that is being edited
      new_page();
      window = editing = 0;
      return 0;
    }
    if (IS_PLACE(e) && y == 15) place_number = editing = b & 7;
    fadable = 1;
    if (e->type == 14) return e->w == 0 || x == 0 ? box(e, 0, 0, 640, 480, 0, 100) : 0;
    if (e->type == 13 && b == 0 && e->w == 640) {
      window = 1;
      return 0;
    }  // dimming = choice window open
    if (x == 618) leads_on = 1;
    if (y < 60 || x == 618 || !fact_row(y)) return 0;  // page number, arrow
    if (x == 120 || x == 176) {
      if (e->type != 13 || b) name_row(e, y);
      return 0;
    }
    if (x >= 460 && !front && !window) add_value(e, y);
    return 0;
  }
  if (in_main || in_sub) {
    text_glow = 0;
    fadable = 1;
    if (a >= 0x663f000 && a < 0x6650000) return window_part(e, x, y);
    if (e->type == 13 && b >= 0x15e && b <= 0x160 && x <= 120) {
      if (!front) rows[row_of(y)].mark = b - 0x15d;
      return 0;
    }  // FS1-FS3: the value belongs to the film recipe
    if (e->type == 13 && b == 0) {  // bars and marks
      if (e->w == 640 && e->h == 480) return 0;
      if (e->w == 6 && e->h == 34 && (x == 83 || x == 435 || x == 540)) {
        if (!painted) current = row_of(y);
        else value_dot(e, row_of(y));
        return 0;
      }  // the value that is set now
      if ((x == 106 || x == 89 || x == 274 || x == 441 || x == 476 || x == 546) && e->w > 300) {
        if (!front && !(in_sub && names_late)) finish_list(in_main);
        return 0;
      }
      if ((x == 100 || x == 83 || x == 268 || x == 435 || x == 470 || x == 540) && e->w == 6)
        return n - check_at < 20 ? page_mark(e, CHECK(y) + 6, 25) : 0;
      if (y >= 440 && e->w >= 176) {
        if (!front && in_sub && names_late) finish_list(0);
        return 0;
      }  // footer
      if (in_sub && x == 54 && e->w == 586) return 0;
    }  // box of the description
    if (in_sub && (b == 0x15a || b == 0x158 || b == 0x159 || (b >= 0x15b && b <= 0x15d) ||
                   (a >= 0x668c000 && a < 0x668f000) || (a >= 0x67ba000 && a < 0x67bc000)))
      return 0;                                       // pictures of the camera with its keys and dials
    if (in_sub && a >= 0x66e4600 && a < 0x66e6000) {  // AF range: near distance, "~", far distance or infinity, "m"
      Row* z = &rows[row_of(y)];
      if (x == 468) z->w = e;
      if (x == 542) {
        z->span = e->type == 13 ? 2 : 1;
        z->w2 = e;
      }
      return 0;
    }
    if (in_sub && a >= 0x6658000 && a < 0x6658800) {  // Frame.io: network, project and user as a small table
      u32 id = x == 328 ? 0 : read_text(e);
      if (id)
        fit_text(e, id, EDGE + (x == 103 ? 0 : 140), 386 + (y - 308) * 22 / 32, 21, 420, x == 103 ? DIM : MUTED, 0, 0);
      return 0;
    }
    if (e->type == 14 && x == 235) return 0;  // frame of the choice window
    if (e->type == 14 && in_sub && x == 0 && y == 0) return box(e, 0, 0, 640, 480, 0, 100);
    if (b == 0x22e && in_my_menu) return 0;                     // line above the description
    if (x == 530 && a >= 0x66f6000 && a < 0x66f7000) return 0;  // "images" behind their number in a folder
    if (e->type == 13 && (x == 618 || b == 0x2f)) {
      if (x == 618) leads_on = 1;
      return 0;
    }
    if ((e->type == 80 || e->type == 15 || e->type == 19 || e->type == 20 || e->type == 13) &&
        fact_row(y - 8 < 60 ? y + 24 : y)) {
      if (in_sub && e->a40 == 0x20 &&
          (x == 103 || x == 448 || x == 484 || (x == 288 && a >= 0x66fb000 && a < 0x66fc000) ||
           (x == 554 && a >= 0x66d6000 && a < 0x66d7400) ||  // parts of the display: symbols, here with a name
           (x == 138 && in_my_menu))) {
        name_row(e, y);
        return 0;
      }
      if (in_sub && (x == 468 || x == 554 || (x == 90 && in_my_menu) || (x == 500 && a >= 0x6753000 && a < 0x6754000) ||
                     (x == 137 && a >= 0x66ca000 && a < 0x66cc000))) {  // the last: names of the access points
        if (!front) add_value(e, y);
        return 0;
      }
      if (in_sub && x == 103 && (e->a40 == 0x24 || (e->a40 == 0x1e && y > 300))) {
        if (front) return 0;
        int narrow = row_count > 4, h = narrow ? 23 : S_TEXT, l = wrap(e, 0, 0, RIGHT - EDGE, h, 0, MUTED, 0),
            dy = narrow ? 26 : 30,
            y0 = 468 - l * dy;  // description: at the bottom, three lines fit below five rows
        if (l) {
          wrap(e, EDGE, y0, RIGHT - EDGE, h, dy, MUTED, 0);
          return 0;
        }
        El* k = copy(e);
        color(k, MUTED);
        return k;
      }
    }
    if (y >= 440 && (e->type == 15 || e->type == 19 || e->type == 13)) {  // info line of the choice window, footer
      if (a == 0x66a2108 || (a == 0x66afd38 && !front && !window))
        finish_list(in_main);  // drawn last, even if no row is selected
      if (front && x == 11) {
        El* k = front_text(e);
        int l = wrap(k, 0, 0, RIGHT - EDGE, 24, 0, MUTED, 0);
        wrap(k, EDGE, 473 - l * 28, RIGHT - EDGE, 24, 28, MUTED, 0);
      }
      return 0;
    }
  }
  if ((a == 0x66afd38 || a == 0x66afed8) && in_main) {
    fadable = 1;
    if (!front && !window) finish_list(1);
    return 0;
  }  // BACK / CLOSE
  static u32 place_name;
  if (x == 129 && y == 15 && e->sw == 0x1e) {  // name of a custom setting; its number comes after it
    place_name = typed_name(e);
    return 0;
  }
  if (IS_PLACE(e) && ((x == 90 && y == 15) || (x == 60 && y == 67))) {
    if (y == 15) new_page();
    fadable = 1;
    place_number = b & 7;
    page_title(e, y == 15    ? place_text("", "  ", place_name)
                  : german() ? place_text("", " umbenennen", 0)
                             : place_text("Rename ", "", 0));
    return 0;
  }
  if ((e->type == 80 || e->type == 15) && x == 90 && y == 15 && e->sw == 0x1e) {
    new_page();
    fadable = 1;
    if (e->image == 0x78a) return 0;  // name of a custom setting: its number belongs to the title
    choices = in_group(OPEN_PAGE);
    u32 id = entries_title(e);
    if (id) {
      page_title(e, id);
      return 0;
    }
    El* k = copy(e);
    place(k, EDGE - 2, Y_TITLE);
    k->sw = k->sh = k->a40 = S_TITLE;
    k->a28 = (k->a28 & 0xffff0000) | 560;
    return text(k, BRIGHT);
  }  // title of the sub pages
  if (e->type == 13 && x == 530 && y == 15) return 0;  // page number of the sub pages
  const int transfer = a - 0x6762c00 < 0xd00;
  if (transfer ||
      (a >= 0x6773000 && a < 0x6774800 && y > 60)) {  // state of the transfers, approvals: clear of the title
    if (x == 328) return 0;                           // colons
    if (transfer) x -= 102 - EDGE;
    y = 92 + (y - 64) * 19 / 20;
    e = copy(e);
    place(e, x, y);
    return general(e, x, y);
  }
  if (a >= 0x6708d00 && a < 0x6711000) {
    fixed_page(5);
    return film_page(e, a, x, y);
  }
  if (a >= 0x6720a00 && a < 0x6723000) {
    fixed_page(6);
    return white_balance(e, x, y);
  }
  if (a >= 0x6560600 && a < 0x6561c00) {
    fixed_page(7);
    return white_balance_field(e, x, y);
  }
  if (a >= 0x6727600 && a < 0x6728f00) {
    fixed_page(17);
    return kelvin(e, x, y);
  }
  if (a >= 0x6741c00 && a < 0x6743400) {
    fixed_page(8);
    return movie_mode(e, x, y);
  }
  if (a >= 0x6736800 && a < 0x6739030) {
    fixed_page(8);
    return movie_mode(e, x, y - 28);
  }
  if (a >= 0x6702a00 && a < 0x6703800) {
    fixed_page(24);
    return teleconverter(e, x, y);
  }
  if (a >= 0x663a000 && a < 0x663f000) {
    fixed_page(13);
    return drive_mode(e, x, y);
  }
  if (a >= 0x66fd000 && a < 0x66ff800) {
    fixed_page(9);
    return steps(e, x, y);
  }
  if (a >= 0x6734800 && a < 0x6735c00) {
    fixed_page(10);
    return grain(e, x, y);
  }
  if ((a >= 0x6586e00 && a < 0x6588200) || (a >= 0x6573d00 && a < 0x6574800)) {
    fixed_page(11);
    return sliders(e, x, y);
  }
  if (a >= 0x67c2f00 && a < 0x67c4300) return time_zone(e, x, y);
  if (a >= 0x6574800 && a < 0x6575d00) {
    fixed_page(18);
    return screen_color(e, x, y);
  }
  if (a >= 0x66c4100 && a < 0x66c7800) {
    fixed_page(12);
    return custom_settings(e, x, y);
  }
  if (film_page_on() && a >= 0x66ac100 && a < 0x66b1000) return 0;  // footer below the sliders
  if (a >= 0x6561c00 && a < 0x6562000) return 0;                    // strip of the drive modes
  if (film_page_on()) {
    if ((a >= 0x6634f00 && a < 0x6635400) || (a >= 0x66a4000 && a < 0x66a5800) || a == 0x6659520) return 0;
  }
  if (a >= (FINDER ? 0x65fd000 : 0x65ff000) && a < 0x6602000) return wheel(e, a, x, y);
  if ((a >= 0x65ba000 && a < 0x65cf000) || (a >= 0x65a5000 && a < 0x65ba000)) {
    fixed_page(PAGE_PLAYBACK);
    return playback(e, x, y);
  }
  if ((a >= 0x65d0900 && a < 0x65ef000 && a != 0x65dc590 && a != 0x65d10c8) || (a >= 0x67ef000 && a < 0x67f1000) ||
      (a >= 0x67e5c00 && a < 0x67e6800 && y >= 440)) {
    static int second;
    if (a < 0x65f0000) second = a >= 0x65e7400;
    fixed_page(14 + second);
    return playback_info(e, x, y, second);
  }  // the viewfinder has its own elements, each 40 pixels further left
  if (a >= 0x67e4000 && a < 0x67ee000 && (y == 448 || y == 480) && !MENU_OPEN) return playback_footer(e, x, y);
  if (view_at && n - view_at < 200 && a >= 0x67e6000 && a < 0x67ee000) return playback_histogram(e, x, y);
  if (a >= 0x67db000 && a < 0x67e1000) {
    fixed_page(PAGE_PLAYBACK);
    return playback_message(e, x, y);
  }
  if ((a >= 0x65f1000 && a < 0x65f3000) ||
      (((a >= 0x659f000 && a < 0x65a2000) || (a >= 0x65f0000 && a < 0x65f1000)) && e->type == 0))
    return playback_head(e, x, y);
  if (a >= 0x6602000 && a < 0x661a000) {
    table_x = 56;
    table_dx = 125;
    table_y = 316;
    return info_display(e, x, y);
  }
  if ((a >= 0x6780000 && a < 0x67a0000) ||
      (a >= 0x6660000 && a < 0x6690000 && e->type == 13 && b - 0xf6 < 34 && (e->w == 80 || e->w == 150))) {
    fixed_page(4);
    return quick_menu(e, x, y);
  }
  // Quick menu, head: name of the selected field on the left, value (each film has its own element) on the right
  if ((a >= 0x6589000 && a < 0x658bc00) || (a >= 0x67a0000 && a < 0x67a0800)) {
    if (e->type == 13) {
      if (b >> 4 == 0x91) place_number = b & 7;  // the C place in use, its name follows
      return 0;
    }
    if (y < 60) fixed_page(4);
    if ((x == 20 || x == 60) && y == 15) {
      El* k = copy(e);
      if (OPEN_PAGE >> 16 == 0x19d) {  // choosing its fields
        k->type = 15;
        k->image = store_text(german() ? "Schnellmen\374" : "Quick menu");
      }
      place(k, EDGE - 2, HEAD_TOP(S_NAME));
      k->sw = k->sh = k->a40 = S_NAME;
      return text(k, BRIGHT);
    }
    if ((x == 20 || x == 21) && y == 51) {
      El* k = copy(e);
      if (x == 21) {
        k->type = 15;
        k->image = place_text("", "  ", typed_name(e));
      }
      k->sw = k->sh = k->a40 = S_HEAD;
      k->y = HEAD_TOP(S_HEAD);
      k->y2 = 0;
      return align_right(text(k, VALUE), RIGHT, 300);
    }
  }
  if ((a >= 0x66aee00 && a < 0x66af300) || (a >= 0x66afb00 && a < 0x66afd30)) return 0;  // quick menu, footers
  if (PHOTO_ELEMENT(a)) return photo(e, a, x, y);
  return general(e, x, y);
}
// Many firmware elements follow the place and width of the one drawn last (0x5ef0950 ...). A replaced or dropped
// element is therefore drawn once more, transparent, after ours, so the firmware's own layout stays as it was.
#ifdef ELEMENT_LOG
static void element_log(El* e) {
  u32 i = (*(volatile u32*)0x10afff0)++ & 1023;
  u32* p = (u32*)(0x10b0000UL + i * 64);
  u32* q = (u32*)e;  // ring for a log of all elements, only in the emulator
  p[0] = (u32)(u64)e;
  p[1] = e->a2c << 16 | (e->a28 & 0xffff);
  p[2] = e->image;
  p[3] = (e->type & 0xff) | (u32)e->zx << 8 | (e->a48 & 0xff) << 24;
  p[4] = q[7];
  p[5] = q[8];
  p[6] = q[9];
  p[7] = q[19];
  p[8] = e->a40;
  p[9] = e->a10;
  const u16* t = 0;
  u16* z = (u16*)(p + 10);
  for (int k = 0; k < 12; k++) z[k] = 0;
  if (!e->a10 && e->image && !(e->image >> 24) && (e->type == 80 || e->type == 15 || e->type == 19 || e->type == 20))
    t = TEXT(e->image, 0);
  if (t)
    for (int k = 0; k < 12 && t[k]; k++) z[k] = t[k];
  else if (e->a10)
    for (int k = 0; k < 12 && ((u8*)(u64)e->a10)[k]; k++) z[k] = ((u8*)(u64)e->a10)[k];
}
#else
#define element_log(e)
#endif
#ifndef LOG_ONLY
#define LOG_ONLY 0  // 1 = only log, let the firmware draw unchanged
#endif
El* interface(El* e, u64 lr) {
  (void)lr;
  element_log(e);
  if (LOG_ONLY) {
    splash_on = 0;
    return e;
  }
  text_mute = 0;
  if (leave_out() || leaving()) return 0;
  if (splash(e)) goto is_blank;
  if (busy()) {
    if (e->type == 15 && !e->a10) busy_text = e->image;
    goto is_blank;
  }
  if (update_shown) goto is_blank;
  {
    El* k = shape(e);
    if (k) {
      El* i = as_icon(k);
      if (i) k = i;
    }
    if (k == e && k->type != 15 && k->type != 80 && k->type != 0 && rgb(k) != GOLD) return e;
    if (k) draw(k);
    text_bold = 0;
  }
is_blank:;
  if (e->type == 16 || e->type == 17) return 0;  // photos and histograms have no opacity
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
  }  // images have no opacity
  u->op = u->op2 = u->op3 = 0;
  u->a64 = 0;
  text_mute = 1;
  draw_raw(u);
  text_mute = 0;
  return 0;
}

// Keys. Events: 1 MENU, 9 BACK, 60 up, 62 right, 64 down, 66 left; +0x400 held, +0x800 released.
// On the start page the keys go from icon to icon, and OK or down in the last row opens the category. In every list
// right goes in and left goes back, at last to the start page.
static int sending;
static void press(u32 t) {
  u32 m[2] = {t, 0};
  log_key(0x80000 | t);
  sending++;
  send_key(m);
  m[0] = t | 0x800;
  m[1] = 0;
  send_key(m);
  sending--;
}
// One level back. From the categories of "My menu" LEFT leads nowhere, only BACK does
static void go_left(void) { press(entry_categories(OPEN_PAGE) ? BACK : 66); }
// On the start page the cursor is ours: a key only moves the light, and the firmware learns the category with OK. So no
// key has to be sent for a step, none can get lost or work twice, and no category is skipped.
// Setup and Net (playback: the same two) are the second part of the menu, another mode of the firmware. It changes to
// it where the parts meet and loads for up to a second. If the category lies in the other part, OK first makes that one
// step, and the category opens once the firmware has arrived.
static u32 since;     // when a key was last sent for it, or when the firmware last did not take any
static int unsent;    // the firmware did not take keys yet: the next one is still to be sent; 2 = with the menu open
static u32 drawn_at;  // when the firmware last drew the categories
static u32 wanted;    // OK opened a category, and no other key came since: time in ms
static int tries;     // so often it is opened once more, should the firmware come back from it by itself
static u32 early;     // OK was pressed before the start page was there, and now the category opens: time in ms
static int second_part(void) { return in_playback ? 1 : simple ? SETUP : 5; }  // its first category
static void enter(void) {
  since = clock_ms();
  unsent = 0;
  const int part = SCENE == SCENE_SECOND;
  crossing = (category >= second_part()) != part;
  OPEN_ROW = (u32)(crossing ? second_part() - !part : category);
  press(!crossing ? 62 : part ? 60 : 64);
}
// The firmware shows its menu before it takes keys: until the camera behind it has changed its mode, every key is lost
// without a trace. Each of its parts keeps a state. These three are the menu of photo and movie, of playback and of
// Setup, ready; and while the one for the change of the mode is not 0, no key counts.
#define STATE_OF(part) (*(volatile u16*)(0x469d948UL + 2 * (part)))
static int takes_keys(void) {
  return MENU_OPEN && !STATE_OF(28) && (STATE_OF(70) == 50 || STATE_OF(55) == 38 || STATE_OF(72) == 3);
}
// It still opens. While the firmware loads the other part, the menu counts as closed. It really is if photo or playback
// are at work again: during the change neither of them is. Right after the battery was changed it takes longest. And
// it is closed if the key did not go out yet, for then nothing loads; but the firmware may count it as closed for a
// moment, and it may draw a list on the way without staying there. Neither of these is the end of the way.
static int loading(void) {
  static u32 closed;  // since when it counts as closed although no key went out: time in ms
  const u32 t = clock_ms();
  if (unsent && MENU_OPEN) unsent = 2;
  if (MENU_OPEN || unsent != 2) closed = 0;
  else if (!closed) closed = stamp();
  if (entering && ((!in_tabs && !at_categories()) || t - entering > 12000 || (closed && t - closed > 400) ||
                   (!MENU_OPEN && !unsent && t - entering > 2500 && t - drawn_at > 1200 &&
                    (STATE_OF(70) || STATE_OF(55)))))
    entering = crossing = unsent = 0;
  return entering != 0;
}
// So the key goes out at the moment the firmware takes it. Should one still get lost, it is sent again, but not before
// that is certain; and a state that is not known here does not hold it up for good.
static void go_on(void) {
  const u32 t = clock_ms();
  if (!MENU_OPEN) since = t;
  else if (!at_categories()) return;
  else if (!takes_keys()) {
    if (t - since > (STATE_OF(28) ? 6000 : 1500)) enter();
  } else if (unsent || (crossing && (SCENE == SCENE_SECOND) == (category >= second_part())) || t - since > 1000) enter();
}
// The icon to which a key leads; -1 = it opens the category
static int next_icon(u32 t) {
  const int i = category;
  int to = i + (t == 62 ? 1 : t == 66 ? -1 : t == 60 ? -COLUMNS : 0);
  if (t == 64 && i / COLUMNS < last_tab / COLUMNS) to = i + COLUMNS < last_tab ? i + COLUMNS : last_tab;
  if (t == 1 || (t == 64 && to == i)) return -1;
  return to < 0 || to > last_tab ? i : to;
}
static void tab_key(u32 t) {
  if (opening || waiting() || loading()) {
    if (queued < 6 && !(entering && (t == 1 || t == 62))) queue[queued++] = (u8)t;  // OK twice is OK
    return;
  }
  if (t == BACK) {
    put_cursor();
    press(BACK);
    return;
  }
  const int to = next_icon(t);
  if (to < 0) {
    entering = wanted = stamp();
    tries = 3;
    if (takes_keys()) enter();
    else since = clock_ms(), unsent = 1;
    loads = crossing || unsent;
  } else if (to != category) {
    wanted = 0;
    category = to;
    browsed = 1;
    put_cursor();
  } else return;
  draw_again();  // the picture shows it and goes on from there (retry()); here, beside the drawing, no fade may start
}
// Each time the categories are built: the keys that had to wait
static void arrived(void) {
  drawn_at = clock_ms();
  if (in_tabs) expected = 0;
  while (queued && !opening && !waiting() && !loading()) {
    const u32 t = queue[0];
    queued--;
    for (int i = 0; i < queued; i++) queue[i] = queue[i + 1];
    if (in_tabs && t == 1) early = stamp();
    if (in_tabs) tab_key(t);
    else press(t);
  }
  // One press is enough: if the firmware is back at the categories though nobody asked for it, the way begins again
  if (in_tabs && !loading() && tries && wanted && clock_ms() - wanted < 4000 && MENU_OPEN && at_categories() &&
      !opening && !waiting()) {
    tries--;
    entering = stamp();
    since = clock_ms();
    unsent = loads = 1;
  }
  if (loading()) {
    go_on();
    if (!fade_running()) wait(30);
  }
}
// The switch row: the menu closes, gets its other lists and opens again with the start page
static void switch_menu(void) {
  want_simple = !simple;
  keep_choices();
  switched = 1;
  switching = stamp();
  press(BACK);
}
// The rows of the Bluetooth page and the USB mode only open from Net, a category that the simple menu does not have:
// the menu of Setup takes OK there as the end of a choice. The full menu opens instead, and RIGHT keys lead over the
// start page to the same entry. If the firmware does not take the last key while it still builds that page, OK stays
// with the photographer.
static Page* goal;     // the page to open there, forgotten with the next key
static u32 goal_item;  // its entry for the cursor
static int at_net_entry(void) {
  return simple && MENU_OPEN &&
         (OPEN_PAGE == BLUETOOTH_PAGE ||
          (PAGE(OPEN_PAGE) == SETUP_PAGE && SETUP_PAGE->items[OPEN_ROW].item == USB_ITEM));
}
static void open_in_net(void) {
  goal = OPEN_PAGE == BLUETOOTH_PAGE ? PAGE(BLUETOOTH_PAGE) : NET_PAGE;
  goal_item = PAGE(OPEN_PAGE)->items[OPEN_ROW].item;
  net_entry = goal == NET_PAGE ? goal_item : BLUETOOTH_ITEM;
  switching = stamp();
  if (goal != NET_PAGE) press(BACK);
  press(BACK);  // Setup
}
static void lead(void) {
  if (!way) return;
  opening = expected = 0;
  if (clock_ms() - way < 400) return;
  way = 0;
  press(66);
  for (int i = goal == NET_PAGE; i < 3; i++) press(62);
}
// Called after each fade. Right after switching on, and while the other part of the menu is being loaded, the firmware
// sometimes does not take a key that is sent. It is sent again until it has worked, then the next one follows.
static void look_again(int ms) {
  wait(ms);
  *(volatile u32*)(0x29b43e8UL + 0x24000 + 0x194c) = 0;  // no picture is being built: the firmware need not wait for it
}
static void retry(void) {
  if (busy()) {
    draw_again();
    return;
  }
  if (!MENU_OPEN || way) return;
  if (quiet ? opening != 0 : waiting()) {
    if (at_categories()) return;
    go_left();
  } else if (loading()) {
    go_on();
    if (fade_next != fade_page) return;
    look_again(30);  // its fade is over, whatever the clock says
    return;
  } else if (in_tabs && (opens(fade_page) || (fade_page == PAGE_START && shown != (u32)category))) draw_again();
  else return;
  if (!fade_running()) look_again(90);
}
static void reopen(void) {
  switching = 0;
  way = net_entry ? stamp() : 0;
  prepare_menu();
  main_page = sub_page = 0;
  opening = stamp();
  press(1);
}
// The pages of Setup end where they end. The firmware would go on to the next one, and behind the last to the page that
// the switch row borrows. A place C1 to C7 ends with the last row of Photo that is not locked. Behind it the firmware
// would open the start page without any entry.
static int at_end(u32 t) {
  const u32* s = (const u32*)0x263ef30;  // 0: open page, 3: entry, 7: number of entries, 9...: 0 = can be selected
  int i = (int)s[3], n = (int)s[7], step = t == 64 || t == 39 ? 1 : t == 60 || t == 38 ? -1 : 0;
  if (!MENU_OPEN || !s[0]) return 0;
  if (PAGE(s[0])->parent != SETUP_PAGE) {
    if (!EDITS_PLACE || PAGE(s[0]) != menu_page(SETUP - 1) || (step != 1 && t != 71)) return 0;
    for (i = t == 71 ? i | 7 : i; ++i < n;)
      if (!s[9 + i]) return 0;
    return 1;
  }
  if (t == 70) return i < 8;
  if (t == 71) return i / 8 >= (n - 1) / 8;
  if (!step) return 0;
  while ((i += step) >= 0 && i < n)
    if (!s[9 + i]) return 0;
  return 1;
}
static void handle_key(u32* m) {
  static u32 swallowed;
  static u32 begun;  // where OK or RIGHT was pressed: our own row or an entry of Net. Both act when the key is let
                     // go, and the key that opened the list or the page is let go there too.
  u32 ev = m[0], t = ev & ~0xc00u, kind = ev & 0xc00;
  if (!kind && !sending && (!in_tabs || (t != 1 && t != 68 && t != 62 && t != 64))) wanted = 0;
  if (!kind && unsent && (t == 7 || t == 8 || t == 10)) entering = crossing = unsent = 0;  // shutter, playback: away
  if (!sending) goal = 0, way = 0;
  if (!kind) begun = 0;
  log_key(ev | (main_page && foreign < 4 ? 0x10000 : 0) | (window ? 0x20000 : 0) | (in_tabs ? 0x40000 : 0) |
          (u32)(selection & 15) << 20 | (u32)row_count << 24 | (u32)sheet << 28);
  if (in_tabs && loading() && (t == 1 || t == 68)) return;  // it already opens
  if (in_tabs && t == BACK && loading()) {
    if (!kind) tab_key(BACK);
    return;
  }  // the same for BACK; the firmware counts the menu as closed meanwhile
  if (MENU_OPEN && main_page && foreign < 4 && !window && !opening && !waiting() && (t == 1 || t == 62 || t == 68)) {
    if (own_row && !in_tabs) {
      if (!kind) begun = own_row;
      if (kind == 0x800 && begun == own_row) {
        begun = 0;
        if (own_row == SWITCH_LABEL) switch_menu();
        else {
          next_accent();
          press(60);
          press(64);
        }
      }
      return;
    }
    if (in_tabs && t != 62) {
      if (!kind) tab_key(1);
      return;
    }
  }
  if ((t == 1 || t == 62 || t == 68) && at_net_entry()) {
    if (!kind) begun = OPEN_PAGE;
    if (begun == OPEN_PAGE) {
      if (kind == 0x800) open_in_net();
      return;
    }
  }
  // Who presses OK again because the list does not show yet means the same OK, not its first row
  static u32 again;
  if (again == t && kind) {
    if (kind == 0x800) again = 0;
    return;
  }
  again = !kind && (t == 1 || t == 68) && MENU_OPEN && early && clock_ms() - early < 600 ? t : 0;
  if (again) return;
  // OK before the start page is reached: right after it, and twice is OK. MENU itself, while no menu is open, is not OK
  if (((t == 1 && !kind && MENU_OPEN) || t == 68) && (waiting() ? MENU_OPEN : opening && clock_ms() - opening < 1500)) {
    if (!kind && queued < 6 && !(queued && queue[queued - 1] == 1)) queue[queued++] = 1;
    return;
  }
  // The firmware ignores MENU while the live view comes back
  if (opening && !MENU_OPEN && clock_ms() - opening > 5000) opening = queued = 0;
  if (t == 1) {
    if (kind == 0x800 ? opening != 0 : !MENU_OPEN) opening = stamp();
    if (!MENU_OPEN) {
      main_page = sub_page = wanted = 0;
      if (!kind) {
        queued = 0;
        prepare_menu();
      }
    }
    send_key(m);
    return;
  }  // MENU while no menu is open (otherwise it is OK)
  if (!MENU_OPEN && !opening && !loading()) {
    send_key(m);
    return;
  }
  if (opening || waiting()) {
    if (!waiting() && clock_ms() - opening > 1500) queued = 0;
    else if (t == 60 || t == 62 || t == 64 || t == 66) {
      if (!kind && queued < 6) queue[queued++] = t;
      swallowed = kind == 0x800 ? 0 : t;
      return;
    }
  }  // keys while the menu opens: right after it
  if (kind == 0x800 && swallowed == t) {
    swallowed = 0;
    return;
  }
  if (kind != 0x800 && at_end(t)) {
    if (!kind) swallowed = t;
    return;
  }
  if (t == 66 && entry_categories(OPEN_PAGE)) {
    swallowed = t;
    if (!kind) go_left();
    return;
  }
  if (!main_page || foreign > 3 || window) {
    send_key(m);
    return;
  }
  if (loading() && (t == 60 || t == 62 || t == 64 || t == 66)) {
    if (!kind) {
      swallowed = t;
      tab_key(t);
    }
    return;
  }
  const int place = editing || EDITS_PLACE;  // the first is 0 for a moment while the list is drawn
  int first_tab = category == 0, end_tab = category >= (place ? SETUP - 1 : last_tab),
      at_top = sheet == 0 && selection <= 0,
      at_bottom = end_tab && sheet >= pz_alt - 1 && selection >= (row_count ? row_count : 8) - 1;
  // The ends are ends: if the firmware wraps around the locked "My", it swallows the keys after it.
  if (t >= 38 && t <= 71 &&
      (in_tabs ? (t == 38 && first_tab) || (t == 39 && end_tab)
               : (t == 38 && at_top) || (t == 39 && at_bottom) || (t == 70 && first_tab && sheet == 0) ||
                     (t == 71 && end_tab && sheet >= pz_alt - 1)))
    return;  // dials: 38/39 row, 70/71 page
  if (in_tabs && (t == 38 || t == 39)) {
    if (!kind) tab_key(t == 39 ? 62 : 66);
    return;
  }
  if (t != 60 && t != 62 && t != 64 && t != 66) {
    send_key(m);
    return;
  }
  if (in_tabs) {
    if (kind == 0x800) return;
    swallowed = t;
    if (!kind) tab_key(t);
    return;
  }
  // The settings of C1 to C7 belong to the page of their place: LEFT leads back there, not to the start page. The other
  // categories lie below and above, the first and the last row are the way.
  if (place && t == 66) {
    swallowed = t;
    if (!kind) press(BACK);
    return;
  }
  if (t == 60 && at_top && !(place && category)) {
    swallowed = t;
    if (!kind && !place) press(66);
    return;
  }  // above the first row lies the start page
  if (t == 64 && at_bottom) {
    swallowed = t;
    return;
  }
  send_key(m);
}  // at the end of the list the firmware itself goes to the next category
#define PAGE_GRID 0x1a0ee90  // the kinds of the framing guide
#define GRID_SHOWN 0xa54     // UI_SETP_LCD_CUSTOM_GUIDE: 0 = on
void key(u32* m) {
  const u32 pressed = m[0] & 0xc00 ? 0 : m[0];
  if (!sending && (pressed - 1 < 71 || pressed & 0x2000) && (MENU_OPEN || update_shown)) awake();
  if (!sending && update_key(m[0])) return;
  if (!sending && !(m[0] & 0xc00)) from_page = MENU_OPEN ? OPEN_PAGE : 0;
  // Who chooses a grid wants to see it. The firmware has a second switch for that, on the page of the indicators.
  if ((m[0] == 68 || m[0] == 1) && MENU_OPEN && OPEN_PAGE == PAGE_GRID) write_setting(GRID_SHOWN, 0, 0);
  if ((m[0] & ~0xc00u) == SWITCH_KEY) {
    leaving_at = playing && m[0] & 0x800 ? stamp() : 0;
    if (leaving_at) draw_again();
  }
  handle_key(m);
}
// On entering a page the firmware asks for the remembered entry (kind 0x16 in, 0x17 back). After browsing in the tab
// row the new category always starts at the top, or the selection would jump; in the same category and back from a sub
// page the row stays. 0x7ffffffe = nothing remembered.
u32 remembered_entry(u32 a, u32 kind, u32 s, u32 d) {
  choose_lists();
  log_key(0xc0000 | (kind & 0xff) << 8 | (s & 0xff));
  if (kind == 0x16 && goal && goal_item && s == goal->number) {
    u32 i = goal_item;
    goal_item = 0;  // the pages below Net have its number too
    return i;
  }
  if ((switched && s) || (kind == 0x16 && s > 0x80 && s < 0xa0 && browsed)) return END_OF_LIST;
  return ((u32 (*)(u32, u32, u32, u32))0x303d07cUL)(a, kind, s, d);
}
