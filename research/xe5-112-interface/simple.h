// The simple menu (menu.json): four categories with the settings of daily use. The firmware keeps showing, checking
// and changing them itself. Its menu is a tree of pages in read-only memory; each has a list of items and a list of
// names. build.py lets the firmware use our copies of five pages and of the list of categories. In the simple menu
// they hold shorter lists, put together from the firmware's own entries, in the full menu the lists they always had.
// Only the last two rows are ours: one leads to the other menu, one changes the accent colour.
#pragma once
#include "menu.generated.h"
#include "values.h"
#include "accent.h"
typedef struct Page Page;
typedef struct {
  u64 item;
  Page* page;
} Item;
typedef struct {
  u32 title, a4, label, ac, inner_label, a14, hint, more[17];
} Name;  // label: in a category; inner_label: on every page below
struct Page {
  u32 number, kind, setting, more[3];  // kind: 0 = category; setting: the setting whose choices the page shows
  Page* parent;
  Item* items;
  Name* names;
  u32 end[2];
};
#define PAGE(a) ((Page*)(u64)(a))
#define SETTING ((u32 (*)(u32))0x2dcf11c)  // value of a setting
#define END_OF_LIST 0x7ffffffe
#define FILM_DIAL PAGE(0x19a2a48)
#define FILM_DIAL_ITEM 0x26
#define FS2_PAGE PAGE(0x199fde0)  // its second item
// Texts of our own rows, the switch and the accent colour; slot() never hands them out
#define SWITCH_LABEL 0x13df
#define ACCENT_LABEL 0x13de
#define IS_OWN(text) ((text) >= ACCENT_LABEL && (text) <= SWITCH_LABEL)
// want_simple: the menu to open; simple, movie: the open menu is the simple one, that of movie mode; switched: it opens
// at the first category, not where it was closed
static int simple, movie, switched;
static u32 net_entry;  // the full menu opens once, at this entry of Net (open_in_net() in menu.c)
#define SETUP (SIMPLE_TABS - 1)
#define FULL_SETUP SIMPLE_PAGES  // its list in the full menu: the usual one with our rows
#define TABLES (SIMPLE_PAGES + 1)
Page menu_pages[COPIES] = PAGE_COPIES;
static Page* menu_page(int i) { return i < COPIES ? &menu_pages[i] : PAGE(STOCK_PAGES[i]); }
// Where the firmware opens the menu again: the category and the item. It has a second copy of all settings, which it
// loads again now and then, also between the key and the menu.
#define LAST_CATEGORY ((volatile u32*)0x297b9b4)
#define LAST_CATEGORY_COPY ((volatile u32*)0x284cb4c)
#define PHOTO_CATEGORY 0x121
#define FLASH_CATEGORY 0x122
#define MOVIE_CATEGORY 0x123
#define SETUP_CATEGORY 0x12c
#define NET_CATEGORY 0x12d
#define BLUETOOTH_ITEM 0x249
#define USB_ITEM 0x24e
#define BLUETOOTH_PAGE 0x18f7840
#define FLASH_PAGE PAGE(0x1994ff8)
#define SETUP_PAGE PAGE(0x1dc0370)
#define NET_PAGE PAGE(0x1909c80)
#define ROOT PAGE(0x19dfc18)  // the page whose items are the categories
#define OPEN_PAGE (*(volatile u32*)0x263ef30)
#define OPEN_ROW (*(volatile u32*)0x263ef3c)
// The cursor is on the categories: the roots of the photo, movie and playback menus
static int at_categories(void) { return OPEN_PAGE == 0x19dfc18 || OPEN_PAGE == 0x194d270 || OPEN_PAGE == 0x1967088; }
#define PLAYBACK_MODE ((*(volatile u32*)0x2a2c3a8 & ~2u) == 4)
static int category;  // the open tab
// The firmware's list as it is; core.c puts in our copies of the first three pages once the interface is there.
Item root_items[] = {{0x11f, PAGE(0x19a87b0)},     {0x120, PAGE(0x1995ea0)},          {PHOTO_CATEGORY, PAGE(0x19dc6b8)},
                     {FLASH_CATEGORY, FLASH_PAGE}, {MOVIE_CATEGORY, PAGE(0x19d40a0)}, {SETUP_CATEGORY, SETUP_PAGE},
                     {NET_CATEGORY, NET_PAGE},     {0x129, PAGE(0x1db9990)},          {END_OF_LIST, 0}};
static Item items[TABLES][MENU_ROWS + 1];
static Name names[TABLES][MENU_ROWS];
#define ITEMS (int)(sizeof(SIMPLE_ITEMS) / sizeof(SIMPLE_ITEMS[0]))
static u16 labels[ITEMS], titles[ITEMS];  // the firmware's texts that our names replace: of the row, of its page
static int ready;
// The settings of a place C1 to C7 are the pages of this menu again. In the simple menu the first one holds FS1 to FS3
// and the way to the places, nothing of which belongs there. So while the firmware edits a place, it is a recipe: the
// rows of its own page from the film simulation to the clarity.
// The mark is set before the page opens and goes back as soon as the place is left, while its page is still shown.
#define EDITS_PLACE (*(volatile u32*)0x2a85a7c)
#define FIRST_OF_RECIPE 0x28
#define LAST_OF_RECIPE 0x3f
static Item recipe_items[16];
static Name* recipe_names;
static int recipe_shown;  // the first page holds them now
static int add_item(int table, int row, const Page* from, const Item* item) {
  const Name* name = &from->names[item - from->items];
  Name* z = &names[table][row];
  if (row >= MENU_ROWS) return row;
  if (table < SIMPLE_PAGES && menu_page(table)->kind)
    for (u32 i = 0; i < sizeof(*z) / 4; i++) ((u32*)z)[i] = ((u32*)name)[i];
  else {
    z->title = name->title;
    z->label = from->kind ? name->inner_label : name->label;
  }
  items[table][row] = *item;
  for (int i = 0; i < SIMPLE_PAGES; i++)
    if (item->page == PAGE(STOCK_PAGES[i])) items[table][row].page = menu_page(i);
  items[table][row + 1].item = END_OF_LIST;
  return row + 1;
}
static void add_own_rows(int table, int row) {
  // Any pages that can always be opened, key() never lets them. The firmware finds the selected row by its item, so
  // they must differ.
  static const Item item[] = {{FILM_DIAL_ITEM, FILM_DIAL}, {1, FS2_PAGE}};
  static const Name name[] = {{.title = 0x351, .label = SWITCH_LABEL}, {.title = 0x351, .label = ACCENT_LABEL}};
  static const Page page[] = {{.items = (Item*)&item[0], .names = (Name*)&name[0]},
                              {.items = (Item*)&item[1], .names = (Name*)&name[1]}};
  add_item(table, add_item(table, row, &page[0], &item[0]), &page[1], &item[1]);
}
static void collect_menus(void) {
  int row[TABLES];
  ready = 1;
  for (int i = 0; i < TABLES; i++) row[i] = 0;
  for (int i = 0; i < ITEMS; i++) {
    const Page* p = PAGE(SIMPLE_ITEMS[i].page);
    int table = SIMPLE_ITEMS[i].place;
    for (const Item* k = p->items; k->item != END_OF_LIST; k++) {
      if (k->item != SIMPLE_ITEMS[i].item) continue;
      const Name* name = &p->names[k - p->items];
      labels[i] = p->kind ? name->inner_label : name->label;
      titles[i] = k->page && k->page->names ? k->page->names[0].title : 0;
      row[table] = add_item(table, row[table], p, k);
    }
  }
  add_own_rows(SETUP, row[SETUP]);
  const Page* p = PAGE(STOCK_PAGES[SETUP]);
  for (const Item* k = p->items; k->item != END_OF_LIST; k++)
    row[FULL_SETUP] = add_item(FULL_SETUP, row[FULL_SETUP], p, k);
  add_own_rows(FULL_SETUP, row[FULL_SETUP]);
  const Item* k = (const Item*)(u64)STOCK_LISTS[0][0];
  while (k->item != FIRST_OF_RECIPE) k++;
  recipe_names = (Name*)(u64)STOCK_LISTS[0][1] + (k - (const Item*)(u64)STOCK_LISTS[0][0]);
  int n = 0;
  do recipe_items[n++] = *k;
  while (k++->item != LAST_OF_RECIPE && n < (int)(sizeof(recipe_items) / sizeof(recipe_items[0])) - 1);
  recipe_items[n].item = END_OF_LIST;
}
// Whatever the firmware asks us about its menu, this comes first.
static void choose_lists(void) {
  const int leaves = recipe_shown && PAGE(OPEN_PAGE) == menu_page(0);  // the page keeps its rows until it is gone
  const int edits = ready && simple && (EDITS_PLACE || leaves);
  if (edits == recipe_shown) return;
  recipe_shown = edits;
  menu_page(0)->items = edits ? recipe_items : items[0];
  menu_page(0)->names = edits ? recipe_names : names[0];
}
// Our name for a text of the firmware in the simple menu (0 = none). Cameras in other languages keep their own.
static u32 simple_name(u32 text) {
  const u16* s = TEXT(0x452, 0);  // SELF-TIMER / SELBSTAUSLOESER
  if (!simple || !ready || !s || base_char(s[0]) != 'S' || base_char(s[2]) != 'L') return 0;
  for (int i = 0; i < ITEMS; i++)
    if (text && (labels[i] == text || titles[i] == text)) return store_text(SIMPLE_ITEMS[i].names[!german()]);
  return 0;
}
static void label_row(u32 label, const char* s) {
  u16* z = slot_text(label);
  while ((*z++ = (u8)*s++)) {}
}
// Before the menu opens: the lists of the chosen menu. Movie mode and playback have menus of their own; they share the
// pages of Setup with the photo menu and always show them in full.
static void prepare_menu(void) {
  if (!ready) collect_menus();
  movie = MOVIE_MODE;
  int photo = !movie && !PLAYBACK_MODE;
  simple = want_simple && photo && !net_entry;
  recipe_shown = 0;
  label_row(SWITCH_LABEL, SWITCH_NAMES[simple][!german()]);
  label_row(ACCENT_LABEL, ACCENT_NAME[!german()]);
  for (int i = 0; i < SIMPLE_PAGES; i++) {
    int table = simple ? i : i == SETUP && photo ? FULL_SETUP : -1;
    menu_page(i)->items = table < 0 ? (Item*)(u64)STOCK_LISTS[i][0] : items[table];
    menu_page(i)->names = table < 0 ? (Name*)(u64)STOCK_LISTS[i][1] : names[table];
  }
  root_items[SETUP].item = simple ? SETUP_CATEGORY : FLASH_CATEGORY;
  root_items[SETUP].page = simple ? SETUP_PAGE : FLASH_PAGE;
  root_items[SIMPLE_TABS].item = simple ? END_OF_LIST : MOVIE_CATEGORY;
  root_items[SIMPLE_TABS].page = simple ? 0 : PAGE(0x19d40a0);  // an end is only an end without a page
  if (simple) switched = 1;                                     // the simple menu always opens at the recipes
  if (net_entry) {
    LAST_CATEGORY[0] = LAST_CATEGORY_COPY[0] = NET_CATEGORY;
    LAST_CATEGORY[1] = LAST_CATEGORY_COPY[1] = net_entry;
    net_entry = 0;
    return;
  }
  u32 last = LAST_CATEGORY[0], first = root_items[0].item;
  if (switched && last > first && last <= NET_CATEGORY) {
    if (LAST_CATEGORY_COPY[0] == last && LAST_CATEGORY_COPY[1] == LAST_CATEGORY[1]) {
      LAST_CATEGORY_COPY[0] = first;
      LAST_CATEGORY_COPY[1] = 0;
    }
    LAST_CATEGORY[0] = first;
    LAST_CATEGORY[1] = 0;
  }
}
// Movie ends the first part of the menu; Setup and Net are the second part and are loaded on the way there. The
// firmware asks for the number of the page (in a list) or the selected item (on the start page) to find out whether
// this is the end. In the simple menu it is Photo.
u32 end_page(void) {
  choose_lists();
  u32 number = ((u32 (*)(void))0x11f53c4)();
  return simple && ready && number == menu_pages[SETUP - 1].number ? 0x85 : number;
}
u32 end_category(void) {
  u32 item = ((u32 (*)(void))0x11f5448)();
  return simple && ready && item == PHOTO_CATEGORY ? MOVIE_CATEGORY : item;
}
// The category that a page belongs to, as its place in the list. The firmware looks for the page itself and takes the
// first category if it is missing. Some of ours are copies, so go by the number; in the simple menu a row can also come
// from a category that the menu does not show, so there it is the tab that is open. -1 = not our business (playback).
static int tab_of(const Page* page) {
  choose_lists();
  const Page* top = page;
  while (top && top->parent && top->parent != ROOT) top = top->parent;
  if (!ready || !top || !top->parent) return -1;
  if (simple && top != page)
    return top == SETUP_PAGE || top == NET_PAGE ? SETUP : category < SIMPLE_TABS ? category : 0;
  for (int i = 0; root_items[i].page; i++)
    if (root_items[i].page->number == top->number) return i;
  return 0;
}
u32 category_of(const Page* page) {
  int i = tab_of(page);
  return i < 0 ? ((u32 (*)(const Page*))0x11f50f8)(page) : root_items[i].item;
}
u32 place_of(const Page* page) {
  int i = tab_of(page);
  return i < 0 ? ((u32 (*)(const Page*))0x11f4f64)(page) : i;
}
// The firmware works out once per page which rows of the list behind it can be chosen and keeps the result under the
// number of the page's category. In the simple menu a row can come from another category than the tab that shows it: the
// firmware would keep the wrong list, never find the one it draws and work all of it out again dozens of times per
// picture. So it keeps the list of the tab, and finds it as long as the same page is open. Pages that are a list
// themselves have a number of their own and stay as they are.
#define PAGE_STATE ((const volatile u32*)0x5ed1fd8)  // [1] number of the open page, [4] the category that shows it
#define IS_CATEGORY(number) ((number) >= 0x81 && (number) <= 0x87)
static u32 kept_page, kept_list;
u32 list_to_keep(void) {
  choose_lists();
  kept_page = kept_list = ((u32 (*)(void))0x610d108)();
  if (simple && ready && IS_CATEGORY(kept_page) && kept_page == PAGE_STATE[1])
    for (int i = 0; root_items[i].page; i++)
      if (root_items[i].item == PAGE_STATE[4]) kept_list = root_items[i].page->number;
  return kept_list;
}
u32 list_kept(void) {
  u32 number = ((u32 (*)(void))0x610d108)();
  return number == kept_page ? kept_list : number;
}
// Where a page comes from: the firmware goes up from `page` to `parent` and remembers the place of `page` in its list.
// In the simple menu a page is opened from the list that shows it, and in the list of categories some are our copies.
typedef struct {
  Page *parent, *page;
} Origin;
Origin origin_of(Page* parent, Page* page) {
  Origin o = {parent, page};
  choose_lists();
  if (!ready) return o;
  if (parent == ROOT) o.page = root_items[tab_of(page)].page;
  else if (simple)
    for (int i = 0; i < SIMPLE_PAGES; i++)
      for (const Item* k = menu_page(i)->items; k->item != END_OF_LIST; k++)
        if (k->page == page) o.parent = menu_page(i);
  return o;
}
// The choices of a row are looked up by the number of a category and the setting: that of the tab, which shows the row,
// or that of the row's own category, whose short list may not have it.
Page* page_with(u32 number, u32 setting) {
  choose_lists();
  Page* page = ((Page * (*)(u32))0x13f2abc)(number);
  int i = 0;
  while (i < COPIES && page != &menu_pages[i]) i++;
  if (!ready || !simple || i == COPIES || page->setting == setting) return page;
  for (const Item* k = page->items; k->item != END_OF_LIST; k++)
    if (k->page && k->page->setting == setting) return page;
  return PAGE(STOCK_PAGES[i]);
}
// The recipe or the film of a film dial position, for the rows FS1 to FS3: 0 = another row
static u32 dial_film(u32 label) {
  // values of the setting in the order of names.json; Acros and Monochrome are followed by their filters Ye, R and G
  static const u8 VALUES[] = {0,    3,    1,    0xe,  0x11, 0xd, 0xc, 0xf, 0x10, 0x12,
                              0x13, 0x15, 0x17, 0x16, 0x18, 8,   0xa, 9,   0xb,  5};
  if (label != 0x12e4 && label != 0x12e6 && label != 0x12e8) return 0;
  u32 id = recipe_name((label - 0x12e4) / 2);
  if (id) {
    fit_name(id, S_VALUE, 300, 0);
    return id;
  }
  Page* films = FILM_DIAL->items[(label - 0x12e4) / 2].page->items[0].page;
  u32 value = SETTING(films->setting);
  for (Item* i = films->items; i->item != END_OF_LIST; i++)
    if (i->item == value && i->page) {
      value = SETTING(i->page->setting);
      break;
    }  // a film with filters: they are a page and a setting of their own
  for (u32 i = 0; i < sizeof(VALUES); i++)
    if (VALUES[i] == value) return value_name(0x95d + i);
  return 0;
}
