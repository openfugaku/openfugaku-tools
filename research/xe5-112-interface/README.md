# X-E5 1.12: a calm interface of its own, run from the SD card

This directory replaces what the X-E5 draws on its LCD and in its viewfinder:
the menus, the live view, playback, the film dial, the quick menu and the
splash screen. The camera's own 1.12 firmware keeps running underneath. The
interface is a RAM patch for an SD start. Nothing in this directory writes the
camera's internal flash, except for the separate card in [`install/`](install/).
It is a research contribution: readable sources, their build, its checks, and
the facts they rely on.

No Fujifilm firmware, ready-made card file, photograph or camera data is
included. You supply Fujifilm's own update file. The build reads no firmware,
and the card builder checks every word it replaces.

> **Do not turn this into an update file.** [`install/`](install/) keeps
> Fujifilm's firmware as it is and adds to blank space beside it.

## What it does

- **Simple menu:** four categories with the settings of daily use. The first one
  opens with FS1, FS2 and FS3, so changing the recipe on the film dial takes a
  few key presses. "All settings" in Setup switches to the full menu, and
  "Simple menu" there switches back. [`menu.json`](menu.json) says what is in
  it.
- **Start page:** MENU shows the categories as large line icons, the selected
  one in the accent colour. With OK the others step back at once, also when the
  firmware still has to load what comes next.
- **Lists:** a large title and six large rows with their values, no lines or
  boxes. An arrow marks each row that leads deeper. Down at the last row goes on
  to the next category.
- **Accent colour:** gold, red, orange, green, blue or white, chosen in Setup.
- **Live view:** shutter speed, aperture, ISO and an exposure scale in one bar
  of dark glass at the lower edge, so the whole picture stays in sight; film
  simulation, image quality and battery above. The information display, the level
  and the grid, one fine line from edge to edge, follow the same style. With the
  camera held upright, the same elements are arranged for that position. What
  changes the next picture (teleconverter, self-timer, drive mode, flash, locks)
  stands in one row below the film simulation, and first in it what the
  autofocus looks for. Warnings of the camera appear as text below the upper row.
  States that last, such as white balance or shutter type, are left to the
  information display. Only a dynamic range other than the one that is set shows
  as small text below the battery.
- **Focus and subject frames:** the same fine frames with rounded corners, in a
  warm white, a calm green and a calm red.
- **Magnified picture:** the factor stands at the upper left, 3x to 12x for the
  focus check on the rear dial and 1.4x or 2x for the digital teleconverter. The
  firmware itself shows no number for the focus check.
- **While the camera works:** one quiet word says that a photo is being stored,
  which takes a moment with clarity in the recipe, or that the sensor is being
  cleaned. A soft light goes through it, and the mark stands small far below. This
  replaces the window with the wheel of dots and takes no longer.
- **Text entry:** names, author and copyright, file and folder names, network
  keys and addresses share one page. The typed text stands large above plain
  letters, and the character to change has the accent colour.
- **C1 to C7:** each place shows its sign and its name in one line, also while
  its settings are edited. An empty place asks whether to create it. In the
  simple menu its first page is the recipe: every value from the film simulation
  to the clarity, then focus and photo.
- **Quick menu:** names and values without tiles, with 16, 12, 8 or 4 fields.
  The pages where its fields are chosen look the same, with names only.
- **Movies:** format and remaining time in one line, and while recording a red
  dot with the elapsed time and a thin red frame. The list of the movie settings
  and the quick menu of the movie mode look like the others.
- **Focus area:** fine dots for the points and the same calm frame as in the live
  view.
- **Updates without a card:** an app sends a new version over USB or Bluetooth,
  and the camera asks before it puts it in. See
  [below](#updates-without-a-card).
- **Playback:** the exposure data at the same places as in the live view, and
  redrawn histogram and information pages.
- **Film dial and other wheels:** a plain list instead of the painted
  canisters.
- **Recipe names:** the camera has no names for FS1, FS2 and FS3. If the
  program that writes the recipes leaves them in the
  [settings](#recipe-names-for-fs1-to-fs3), the live view, the film dial and the
  list "Recipe" show them. Otherwise the film is shown.
- **Viewfinder:** the same design in its own proportions.
- **Start and end:** a splash screen with the mark, an italic _ƒ_, and the
  version, and no live picture before it. Switching off shows the same mark at
  the same place with a short goodbye.
- **Transitions:** a short cross-fade between pages. The selection answers in
  the very next picture: the new entry is lit at once, and only the one that was
  left dies away. A long list rolls by one row. Nothing moves sideways.
- **Type and icons:** [Geist](https://github.com/vercel/geist-font) with its
  own anti-aliased renderer, and line icons drawn for this interface. Characters
  that Geist lacks, such as Chinese, are still drawn by the firmware.

Every value, limit and side effect of the camera's settings is the firmware's.
Settings that the simple menu leaves out keep their values. The interface stores
one byte of its own, the accent colour and the choice of the menu. It lies in a
setting that this camera does not use (see
[the findings](#findings-that-apply-to-other-x-e5-work)). The firmware saves it
with all others when the camera is switched off.

## Build it

You need Python 3.11 or later, clang with the AArch64 target and `ld.lld`. From the
repository root, with your own X-E5 1.12 `FWUP0036.DAT` (SHA-256
`0982ffa51332e148134df378ecd3e485e798eeb4ce91738509bfa0b6629e1e52`):

```sh
python3 research/xe5-112-interface/build.py build/xe5-interface
cargo run --release -p fujimod-recovery --bin fujimod-sd-card -- \
    sd-boot-v1-startup xe5-112 FWUP0036.DAT build/xe5-card \
    --ram-patches build/xe5-interface/interface.json
```

`build.py` writes 81 changed words and two payloads: the core of the interface,
and its drawing code, type and texts, which are packed. Another compiler gives
other payloads, so these hashes hold only for Apple clang 21.0.0 with
LLD 23.1.4, the one of `marble_init.bin` also only with the card tool of `d518c608`:

| File              | Bytes         | SHA-256                                                            |
| ----------------- | ------------- | ------------------------------------------------------------------ |
| `interface.bin`   | 12,800        | `2c82c606742cd8d2ff08d62481cfcc131c072afc7991e9636a984e4eb2178ca3` |
| `piece.bin`       | 77,792        | `ac15d6beeff6f74434c77d75ff82d5714ea4e70c6ff307f3b27c0e3147671628` |
| `ffboot.bin`      | 1,031,775,232 | `2e0b148e6ad5a949cc84766de26a705c290fbbd72667781cc072efce1ef97f51` |
| `marble_init.bin` | 230,912       | `d50c0b4d158be277108b691bfdab7f433f5883ea7b66248137e5aac1cff802a9` |

Copy the files from `build/xe5-card` to a FAT32 card. Unplug USB, remove and
refit the battery with the card inserted, hold both dials pressed and switch
on. Starting normally, without the dials, runs the camera's own firmware. If
the card's firmware hangs, remove the battery.

## A small card instead of 1 GB

The card above carries the whole firmware. The second kind, SD boot v2, starts
the 1.12 firmware that is installed in the camera and only brings the changes,
about 335 KB:

```sh
cargo run --release -p fujimod-recovery --bin fujimod-sd-card -- \
    sd-boot-v2 xe5-112 build/xe5-starter
python3 research/xe5-112-interface/install/cards.py \
    build/xe5-starter/marble_init.bin build/xe5-cards
```

Copy the three files in `build/xe5-cards/try` to a FAT32 or exFAT card and start with
both dials pressed, as above. `FUJIMOD.BIN` is the core; the packed rest lies in
`FUREZ.BIN`, and the starter needs both from the same build. The other folder,
`install/`, is the [card that writes to the camera](install/). An X-E5 has [started from it](#tested-on-a-camera),
faster than from the 1 GB card. That was with the loader from before `17a70e7c`,
which read FAT32 only. The present one also reads exFAT, the format of cards
larger than 32 GB. With it the interface starts in the emulator from a FAT32 and
from a 128 GB exFAT card. On the camera it has read a FAT32 card, the one that
installed version 1.1.6, and on a second X-E5 a 128 GB exFAT card
([reported](https://github.com/openfugaku/openfugaku-tools/issues/1526) on 2026-12-31).

This card needs the installed firmware to be intact. In the emulator it did not
start with the firmware's setup stage erased from flash, the 1 GB card did.

The starter checks and changes words of the first program part only, because the
firmware loads the other two later. The interface therefore changes those
itself. `hook_module` runs after the menu data has been loaded (`0x15b6a74`),
`hook_overlay` after each overlay (`0x15fa9e4`). Each compares all of its words
with the firmware's first and changes none if one differs. In the emulator a
missing, cut off or altered `FUJIMOD.BIN`, one for another firmware, and a word
that differs all led to the camera's own interface. The starter's lamp signals
come first.

The resident region in the catalog began at `0xf30000` with 64 KiB, too little
for this interface. It now covers the free area described below,
`0xf2d000..0xf41000`.

## Choose what the simple menu shows

`menu.json` lists the rows of the simple menu. Each has the page it comes from,
its number there, and its German and English name:

```json
["photo", "0x54", "Selbstauslöser", "Self-timer"]
```

A page holds up to 8 rows. In Setup, two of them are taken by the switch to the
full menu and the accent colour.
`menu.py` turns the file into tables during the build and refuses a page that is
too long, a name over 31 characters, and an item from the wrong part of the
menu (see [the findings](#findings-that-apply-to-other-x-e5-work)). It cannot
know whether an item number exists. A camera set to another language keeps the
firmware's names for the rows.

## Recipe names for FS1 to FS3

C1 to C7 have a name in the camera, FS1 to FS3 only their values. The interface
reads the names from 100 bytes of the camera's settings that the X-E5 does not
use. They lie in ten texts for the top display of larger models, shown while the
camera is off (`UI_SETP_DOTLCD_POWOFF_STR_INFO_STR_1` to `_10`). In 18 settings
files of one X-E5 they were all zero.

| Bytes | Content                                             |
| ----- | --------------------------------------------------- |
| 0-3   | `FZN1`                                              |
| 4-35  | FS1: film, then the name in ASCII, up to 25 letters |
| 36-67 | FS2                                                 |
| 68-99 | FS3                                                 |

The rest of each 32 bytes is zero. The area starts at 5964 in the settings file
that the camera sends over USB (RAW CONV./BACKUP RESTORE, 70,524 bytes), and at
5804 in the settings in memory (`0x297b950`). The film is a copy of the byte at
1991, 1994 or 1997 of the file. A name counts only while both are equal and the
position's FS recipe is on (34500 to 34502). So choosing another film on the
camera brings back the name of the film.

Two rules of the firmware for whoever writes this file:

- **Bytes 6081 to 31385 are not restored.** They hold the network settings, such
  as FTP, Wi-Fi and Bluetooth. The camera blanks them in the file it sends
  (`0x13f1a48`) and keeps its own values when it reads one. So zeros there do not
  mean that a setting is unused. Version 1.1.4 looked for the names at 30368, and
  the camera dropped them on 2026-12-28.
- **The checksum** is the 32-bit number at 288: the sum of all bytes from 168 on,
  without itself and without 59920 to 63355. The camera checks it at `0x13f1cb8`.
  The rule matches all 18 files.

In the emulator the firmware's own import (`0x13f1b24`) took over a file with
names at 5964. They were in the next file it made and in the flash, and after a
cold start the interface showed them. On 2026-12-28 an X-E5 took over names
written there over USB. They were in the next files it sent, and version 1.1.5
showed them.

## Updates without a card

The camera takes a file with all of its settings over USB and over Bluetooth, and
hands one out. The interface uses this way for its own updates:

1. An app cuts the new `FUREZ.BIN` into parts and sends each one as a settings
   file with a wrong sum. The firmware refuses such a file, as it always does, and
   changes no setting. `hook_settings_in` sees it first and keeps the part.
2. The next settings file that the camera hands out carries the answer: the
   version that runs, which blocks of 4 KB have arrived, and what stands in the
   way. The app sends what is missing.
3. Once everything is there and the sum of the whole is right, the camera shows a
   page over the live picture or a photo: from which version to which, MENU/OK to
   put it in, BACK for later. It waits for the end of a menu or a take. A key
   counts there only after the page has been in sight for 0.7 seconds, so one that
   was meant for the menu installs nothing.
4. Only MENU/OK there writes, and only the place of the interface at `0x60000`,
   never the start block or Fujifilm's setup. Every sector is read back. The new
   version runs from the next start on. If writing fails, the page says so and
   offers to try again; the new version is still in memory. If the power goes off
   in between, the camera starts with Fujifilm's own interface, and the card
   repairs it. So the clock that switches the camera off starts anew with every
   part and before writing, and nothing is written once it is going off.

`receive.c` does the first two steps, `update.h` draws the page.
[`parts.py`](parts.py) says how a part and the answer look, byte by byte, and makes
all parts from a backup of the camera's settings:

```sh
python3 research/xe5-112-interface/parts.py FUREZ.BIN SETTINGS.DAT build/parts
```

An update has to find the version in the flash that is running. If the interface was
started from a card and the camera's memory holds another version or none, every file
is refused, because the start block there may not be able to load it. A part can also
name the start block that its version needs. The apps and `parts.py` leave that open:
the one that comes with 1.2 loads every version so far. In both cases, and while the
camera is set to traditional Chinese, whose font needs the memory, the
[installing card](install/) does it.

Over Bluetooth this has run on a camera several times since 2026-12-31. An update over
the cable has not. In the emulator the parts were handed to the firmware's own import,
because its USB port and its Bluetooth do not work there.

Bluetooth carries a file in pieces, and the camera confirms each one. Fujifilm's firmware
has room for 240 bytes in a piece and refuses more than 120. Since version 1.2.4 the
interface changes that one number (`LIMITS` in `build.py`), and the apps send pieces of
up to 234 bytes to a camera that runs it; with what surrounds them, these just fit into
one packet. The firmware has two ways to take a file, each with a check of its own; the
one that counts is behind the request 1, which the apps send. A whole file has room for
35,264 bytes there, and since the firmware does not check that, the apps do. On the
camera each piece takes about 0.1 seconds, whatever its size, so a whole update went
from 114 seconds to 57.

While the menu is open, a phone that asks for the settings hears "not now" and asks
again (`menu_in_use()`). Up to version 1.2.2 the firmware said yes: a list that was
being opened then waited about two seconds until the phone had everything, and after that
the camera went back to the live view.

## Tested on a camera

One X-E5 with factory 1.12 firmware:

- **2026-12-27:** two early builds started from the card in about 10 seconds.
  The menus, the live view and, in the second one, the splash screen worked.
- **2026-12-28, commit `d08c9e0f`:** started the same way, with its code and
  data packed. Two faults showed: the live picture flashed up for a moment
  before the splash screen, and the categories sat too close to the upper edge.
- **2026-12-28, commit `8be307d0`:** corrects both. Asked about the start, the
  simple and the full menu, the viewfinder, playback and the movie display, the
  camera's owner reported no fault.
- **2026-12-28, version 1.0 from the small card, commit `b2271c4e`:** the camera
  started its installed firmware with the interface, splash screen first, and
  clearly faster than from the 1 GB card. The owner took a first look through
  the interface and found no fault.
- **2026-12-28, two builds of version 1.1 from the small card:** both started at
  once. In the first one MENU led into the list "Recipe" instead of to the start
  page, and from Photo to Setup both icons sometimes showed the accent colour.
  In the second one the owner saw neither fault again and named two small ones:
  the icon of Setup lit up late, and in playback a dark strip lay under the
  values until the next picture. Commit `0e38b591` corrects both.
- **2026-12-28, version 1.1.1, [installed](install/) in the camera:** it starts
  without a card and without the dials. The owner found both of these faults
  gone and the accent colour kept. The step from Photo to Setup seemed to stall.
- **2026-12-28, version 1.1.2, installed as an update:** starts without a card,
  and the stall is gone. The very first step from Photo to Setup flickered
  between the two icons. It did not happen again, also not after a restart, and
  the emulator has not reproduced it. When switching off, a page of the firmware
  flashed up.
- **2026-12-28, version 1.1.3, installed as an update:** starts without a card.
  Switching off from the live view and from the menu shows the goodbye, and
  nothing else flashes up. A recipe written over USB arrived. With the camera
  held upright, the exposure compensation lay over the ISO value.
- **2026-12-28, version 1.1.5, installed as an update:** starts without a card.
  Recipe names written over USB appear, and with the camera held upright the
  exposure compensation no longer covers the ISO value.
- **2026-12-29, version 1.1.6, installed as an update:** starts without a card.
  Splash screen, start page, recipe names and goodbye are as they should be. On
  the very first step from Photo to Setup after the update the light jumped
  quickly between the two, as it had with version 1.1.2; later steps were fine.
- **2026-12-29, version 1.1.7, installed as an update:** starts without a card,
  and the light no longer jumps.
- **2026-12-29, version 1.1.8, installed as an update:** starts without a card.
  The owner approved the pages for storing and cleaning and the focus frame, and
  named three faults. On the start page Setup was sometimes skipped after
  changing from the simple to the full menu, and the light could not be moved
  down or left. The way out of "My menu" led over a page with nothing but its
  title. And the interface covered the factor of a magnified picture.
- **2026-12-30, version 1.1.10, installed as an update:** starts without a card.
  The owner named four faults. On some ways over the start page Setup was still
  skipped. The live view no longer showed the aperture, although the viewfinder
  did. LEFT from the settings of C1 to C7 led to a page that belonged to neither.
  Switched off during playback, the camera showed no goodbye.
- **2026-12-30, version 1.1.11, installed as an update:** starts without a card.
  The owner found that everything works better and named what was left. On the start
  page the stick sometimes had to be pressed twice. The sign for the head and the
  eye did not match the others and stood too close to the exposure compensation.
  The grid could not be seen after its kind had been chosen, and the firmware's
  own sign "DR100" appeared at the right.
- **2026-12-31, version 1.2.0, installed as an update from the card:** starts without
  a card. The owner found the rest good and named one fault that was left: Setup,
  and now and then Photo, often opened only with the second press of the stick.
- **2026-12-31, the first update from an app:** the iPhone app sent a test version
  with the number 1.2.1 over Bluetooth, MENU/OK installed it, and after switching the
  camera off and on it was running. The page after installing did not make it plain
  enough that this is still to be done.
- **2026-12-31, version 1.2.2, installed over Bluetooth:** Photo and Setup fell back to
  the start page with the first press, and the bar of the update moved in steps.
- **2026-12-31, two test versions on the way to 1.2.3, installed over Bluetooth:** with
  the first one Photo and Setup open with one press. Right after that update Recipe and
  Setup once loaded for two seconds and ended in the live view; the second one answers
  the phone as described above, and the owner found no fault in it. In the film they made
  of it, the last row of the full Setup list has a wrong name: the end of a long
  text from Photo had run into it. Version 1.2.3 corrects that as well.
- **2026-12-31, version 1.2.3, installed over Bluetooth:** with the iPhone app that sends
  all parts in one go, the transfer took about two minutes.
- **2026-12-31, two test versions of 1.2.4, installed over Bluetooth:** the first one
  still refused the larger pieces, because the change was made in the check for the
  other of the two ways, and the app went on with small ones. The second one, which is
  version 1.2.4, took a whole update in three parts and 57 seconds.
- **2027-01-01, version 1.2.4 in use:** the owner found that in the simple menu the way
  to edit C1 to C7 ends at the short list with FS1 to FS3. Version 1.2.5 shows the
  recipe of the place there. Two faults nearby that only the emulator showed are
  corrected with it: the empty start page behind the last row of a place, and the old
  key signs below the white balance.
- **2027-01-01, version 1.2.5, installed over Bluetooth:** the owner found no fault in it.

Version 1.0 differed from `8be307d0` only in the version number on the splash
screen. Version 1.1.1 also corrects two faults of version 1.1 that only the
emulator had shown: opening Bluetooth in the simple menu started pairing at once,
and entering Setup could change the accent colour.

The stall came from the firmware, which loads the second part of its menu on that
step. Version 1.1.1 did so in the middle of the fade. Since 1.1.2 the mark moves
first and the loading starts after the fade. Keys pressed meanwhile count, BACK
included.

Version 1.1.3 added the goodbye and leaves out the page that flashed up. In the
emulator the power goes off at the same moment as before.

Version 1.1.4 shows recipe names and moves the exposure compensation to the
second row when the camera is held upright. While the exposure is locked, "AEL"
takes the place of the image quality, because it touched a long ISO value. The
names did not arrive: the camera drops that part of a settings file.

Version 1.1.5 reads the names from
[another place](#recipe-names-for-fs1-to-fs3).

Version 1.1.6 has a new mark on the splash screen, the goodbye and the start
page, which also shows the version.

Version 1.1.7 puts mark and version into the corners of the start page, both at
the same distance from the upper edge and from the side. The light on the start
page now stays on the icon that was chosen, even if the firmware reports the
former category again while it loads the second part of its menu. An emulated
firmware that did so made the light of version 1.1.6 jump five times a second;
whether the camera does the same is not proven, but there the light has been
steady since. In the emulator, 37 key sequences through both menus and playback
ended on the expected page and row.

Version 1.1.8 has its own page for storing a photo and for cleaning the sensor,
and the focus frame with rounded corners. The pages on which entries are added
to "My menu", moved and removed are lists like all others now.

Version 1.1.9 corrects the three faults that version 1.1.8 showed on the camera:

- A key on the start page is sent again only if the firmware's cursor has not
  moved. Version 1.1.8 looked at the picture alone, so a key that worked late was
  sent twice. In the emulator, with a cursor that reports 200 ms late, 1.1.8
  ended on the wrong category in 7 of 7 key sequences and 1.1.9 in none.
- The categories of "My menu" are a list of their own that comes before the
  entries. The empty page was the firmware's narrow column with their symbols.
  LEFT now leads back one level at a time.
- The factor of a magnified picture is shown, on the display and in the
  viewfinder, also with the camera held upright. The focus check could not be
  started in the emulated viewfinder; there only the teleconverter is checked.

On the camera all three are gone, but another fault showed: DOWN and UP on the
start page of the full menu often ended on the wrong category.

Version 1.1.10 corrects that. The categories are two rows for the photographer
and one column for the firmware, so DOWN was four steps of the firmware's cursor,
sent one after the other while the page was being drawn. Another task of the
firmware takes the keys, and one that is sent while it draws has to wait. Version
1.1.9 took it for lost after 100 ms and sent it again; then both worked, and at the
upper end the cursor even ran on to the last category. Now the cursor is put right
before the chosen category, one key does the rest, and a key counts as lost only
after 700 ms. In the emulator, with keys that reach the firmware 160 ms late while
it draws, 1.1.9 was wrong or still wandering in 2 of 9 key sequences and 1.1.10 in
none, also with every key 350 ms late. On the camera that was not enough.

The owner of the camera also named pages that stayed on the screen although the
next one was open, after a second key in quick succession: ISO Auto, the recipes
behind FS1 to FS3, and face and eye detection. The firmware moves such a page in
and draws no other one before that motion has ended. The interface fades instead,
and now reports the end of its fade in place of the motion (`fade.h`). The list of
paired devices was empty because the firmware draws their names after the mark of
the selected row, and later than all other names.

For this version a tool walks through the whole menu in the emulator. It opens
every row with OK and with RIGHT, also with a second key 60 and 180 ms later,
takes values, goes back, and compares page, row and picture; the pictures were
looked at as well. It found four more faults: the list behind an occupied place of
C1 to C7 was black, the Flash list stayed empty after BACK, the list for adding
display settings to "My menu" was the firmware's, and the quick menu with 12, 8 or
4 fields kept its tiles.

Version 1.1.11 corrects the four faults of version 1.1.10:

- On the start page no key goes to the firmware any more until a category is
  opened. The light moves in the interface alone, so no key can get lost there or
  work twice. Opening a category in the other part of the menu, Setup or Network,
  first makes the one step that has the firmware load it
  ([how](#findings-that-apply-to-other-x-e5-work)).
- The aperture is back. A rule for the hints at the lower edge had taken it for
  one of them.
- LEFT from the settings of C1 to C7 leads to the page of that place, and pages
  that the firmware has only half built on the way are left out.
- Switching off during playback shows the goodbye. The firmware draws only two or
  three more pictures there, so it comes without a fade.

The light also stays on its icon when the menu is closed and opened again, and the
image quality returns as soon as the exposure is no longer locked. A key during a
fade no longer lets the live view flash through the menu, the selection answers
faster, and the word on the pages for storing and cleaning is half as large.

The walk through the menu had not found the first fault because it waits after
each key. Another tool now presses random keys at random moments on the start page,
opens and closes lists and the whole menu, and compares light, cursor and opened
page with a simple model. Version 1.1.11 came through 37 key sequences
without a difference and through eleven random runs without a fault. Every page that
can be opened from the lists of the photo menu was also opened right after a step,
and eight choice windows were closed during quick steps.

Version 1.1.12 changes what the owner named after 1.1.11, and the bar:

- The stick or MENU/OK, pressed while the start page is still opening, is kept and
  opens the category as soon as the page is there. A second press meant for the
  same step no longer falls into the list that opens.
- The sign for faces, eyes and subjects is a line drawing like the others and stands
  first in the row below the film simulation.
- The grid is one line without a shadow, from edge to edge, and keeps its thirds of
  the whole picture. Choosing a kind of grid also switches it on. The firmware has a
  second switch for that on another page, and the simple menu did not say so.
- The bar with the exposure values is dark glass instead of black, so nothing of the
  picture is hidden. The values have the fine dark edge of the other texts, which
  keeps them readable on snow. Photos in 16:9 and movies leave a black strip above
  and below the picture; there the values stand in the lower one, like the head
  line in the upper one.
- "DR100" to "DR800" is text in the interface's own type. The firmware draws the
  sign in yellow if the range differs from the one that is set; 1.1.11 had only left
  out the white one.

In the emulator version 1.1.12 came through the same 37 key sequences without a
difference and through eleven random runs without a fault. Every row that can be
opened in the lists of the simple and the full menu was also opened right after a
step, 269 cases in all, and 19 choice windows were closed during quick steps. The
goodbye was looked at from the live view, playback, both levels of the menu, movie
mode and the viewfinder.

Version 1.2 takes updates from an app and redraws the pages that had kept the
firmware's look: the list of movie settings, the quick menu of the movie mode, the
tone curve, the grid for the white balance shift, the access points and the focus
area. For this it needed room. The free area was full, so the drawing code, the type,
the icons and the texts now lie in 128 KB that the firmware sets aside for its menu
font and never uses, and the interface comes in two pieces.

In the emulator version 1.2.0 came through the same 37 key sequences with the same end
states as 1.1.12, and through fourteen random runs without a fault. Every row that can
be opened in the lists of the simple and the full menu and in the menu of the movie
mode was also opened right after a step, 352 cases in all, and 21 choice windows were
closed during quick steps. The install card updated from the versions 1.1.1 to 1.1.12,
removed 1.2.0 and installed it again. With a missing, cut off or altered file, and
after a power cut at seven moments of writing, the camera started either Fujifilm's
interface or a complete one of this project. The update from an app was tried with
parts damaged, missing, doubled and in another order, with a wrong file, with a menu
open, in playback, while recording, with MENU/OK pressed just before the page came,
with a flash that fails, and with the camera about to switch itself off. A review of
this part had found nine weak points before; each has a test now.

Up to version 1.2.2 Photo and Setup often needed a second press on the camera: the title
showed for a moment, then the start page was back. The emulator never did that. A test
version that wrote down every key and every picture with its time found the cause on
2026-12-31: each core of the camera has its own counter `cntvct_el0`, and they were 27
seconds apart. Keys and drawing run on different cores, so the interface took a press for
one that had been waiting far too long, and gave up. With the same difference put into
the emulator, 1.2.2 shows the fault. Since 1.2.3 every time comes from the clock of the
camera's kernel, which all cores share, and one press opens the list there.

The firmware also shows its menu before it takes keys. While the camera behind it still
changes its mode, a key is dropped without a trace, in Fujifilm's own menu as well. Since
1.2.2 the interface waits for that and sends its key again. In the emulator, with a camera
that was kept busy 300 to 1800 ms longer, the list opened 40 ms after the firmware was
ready. Meanwhile the title of the page is already there. After an update the page says
first that the camera has to be switched off and on, and until then the start page shows
"after restart" beside the new version.

Image quality and image size in the simple Photo list follow every key at once. The
owner had noticed that the whole interface lagged there. The firmware works out once
per page which rows of the list behind it can be chosen, and keeps the result under
the number of the page's category. These two rows come from Image, not from Photo, so
it kept the wrong list, never found the one it drew, and worked all of it out again
dozens of times per picture. From the key to the new picture this took 70 to 340 ms,
in 1.1.11 as well as in 1.2.0; now it takes 60 to 70, as in the full menu and in Fujifilm's
own. Every other page behind the simple menu was measured as well: 40 to 70 ms, and 40
to 120 where the firmware applies each choice at once, for example the stabilizer,
which is the same in Fujifilm's menu.

**Not tested on a camera:** an update over the cable, a full session of shooting or
recording, every single page of the menu, and other lenses than the owner's. The camera
ran in German; the emulator also in English and with single pages in Spanish, Chinese
and Arabic. The remaining languages are untested. Do not rely on this for photographs
that matter.

## Known limits

- While the camera changes between the simple and the full menu it drops keys, in
  the emulator for up to a second.
- The simple menu is for photos. Movie mode and playback always show their full
  menus.
- After a change of language, the interface's own two rows in Setup keep the old
  language until the menu is opened again.
- The simple menu borrows the connection mode and the pages behind Bluetooth from
  the full menu. The first one takes about two seconds to open, and the screen is
  dark meanwhile. BACK leads to the list in the full menu and then out of the
  menu; the next MENU opens the simple menu again.
- Movies keep the landscape layout when the camera is held upright.
- Waking from power-off without the dials starts the camera's own firmware,
  unless the interface has been [installed](install/).
- Capitals are turned into normal spelling by word lists (`names.json`), which
  exist for English and German. The German list also shortens or rewords some
  labels and hints. It holds a checksum of 24 bits in place of the firmware's
  text, and `names.py` refuses a list in which two of them are equal.
- Fujifilm's traditional Chinese needs the memory in which an update from an app
  is collected. In that language the camera says so, and the card updates it.
- The histogram colours are the firmware's.
- Playback shows the film of a picture, not the name of the recipe. A picture
  does not store that name.
- While the live view comes back after the menu was closed, for up to half a
  second, the camera ignores MENU. Fujifilm's own menu does the same.

## Findings that apply to other X-E5 work

**The images are loaded again at start-up.** The section with the icons and
painted pictures, `0x681000..0xf2c7d8`, is read from internal flash after the SD
start (`0x15b7a10`). Whatever a card puts there is lost. An early build kept its
data there and passed every run from a saved state, but not a cold start. This
interface packs its drawing code, type, icons and texts with LZMA in the free
area below. At the first drawing it unpacks them to `0x8c5000`, over the picture
of a film canister that it no longer shows. It checks a sum and a marker. If
that fails, the camera shows its usual interface in the changed colours.

**Code runs from the image section.** The camera's page table maps
`0x4000..0x1714000` as one range, writable and executable at EL1. Unpacked code
can therefore run there after the usual cache maintenance (`unpack.c`).

**Free area.** `0xf2d000..0xf41000` is zero in the RAM image and code there ran
on the camera. The ranges `0x6d000..0x81000` and `0xfa2000..0xfd9000` are zero
in the image too, but the camera uses the first and start-up clears the second.

**The timer frequency is not set.** After an SD start `cntfrq_el0` is 0 and the
counter runs at 9.66 MHz. The emulator's `unicorn` engine shows the same; the
`hypervisor` engine counts at 24 MHz with the register set.

**Each core counts for itself.** On the camera the `cntvct_el0` of two cores were 27 s
apart, and keys and drawing do not run on the same one. A time that two tasks share has
to come from the kernel: ThreadX counts at `0xa1720`, one step every 10 ms, on core 0
only (`0x88d58`). The firmware's own waits confirm the 10 ms: `(ms + 9) / 10 + 1`
(`0x8fa04`). The emulator's cores agree, so it does not show such a mistake.

**Fades end one step early.** The firmware's animation (`0x64f06f4`) draws a
picture every 30 ms and stops one step before its final value. A 180 ms fade to
100 stays at 87 until something else redraws the page. `fade.h` aims one step
further.

**How the firmware animates.** The same function does not call the drawing code
for each step. It changes the finished elements, which hang in one list per layer
(`0x5ef4dd8 + 16 * layer`), and shows them again. Kind `0x10` changes the
opacity, kind 1 the position. It takes only elements whose flag at `+0x4c` is
set. When the selection moves, the interface draws the old state of the entry that
was left, covers it and draws its new one, both in a layer further in front. Only
that layer is then flagged (`change.h`).

**Animations belong to the task that draws.** A key arrives in another one. If it
starts an animation while a step of the last one is being made, that step reaches
the screen broken: up to version 1.1.10 the live view could flash through the menu
for two pictures when a key came during a fade. A key now only notes what it
changes and asks for a new picture (`0x30f8cc8`), and all else follows from there.

**A fade needs a part that takes part.** The firmware makes the next step only when
the last one changed something. If no part of the picture is flagged, the fade
stands still for ever, and so does the page change that waits for its end. The
layers of the old state differ between a list and a choice window, so they are
noted while the picture is drawn instead of being written down as numbers.

**A timer without a task.** An animation calls the function given to it on its
last step and does not touch its own state afterwards, so that function may start
the next one. An animation from 100 to 100 is therefore a timer (`fade.h`).

**The menu does not take every key.** While it opens, and while the part with
Setup and Network is being loaded, the menu drops keys that are sent to it. The
open page at `0x263ef30` and its row at `0x263ef3c` show whether a key was
taken. `0x15fcf20` only leaves a key as a message for another task, so the row
can change much later, above all while a page is being drawn. The row may be
written: the next key counts from there. The interface therefore keeps the light
of the start page itself and writes the row before the key that opens a category.
Setup and Network cannot be opened by writing the row alone. The step from the
last category before them to Setup, or back, has to be a real key, and the menu
counts as closed for up to a second then. The number of the screen at `0x5f8dfb8`
tells which part is loaded: 363 the first one, 364 Setup and Network, in playback
365 and 364. During that loading the firmware draws the page only twice a second.
The menu can be open and drawn and still drop every key. Each part of the firmware
keeps its state as a 16-bit number in a table at `0x469d948`. The menu takes keys while
number 70 is 50 (photo and movie), number 55 is 38 (playback) or number 72 is 3 (Setup
and Network), and number 28 is 0: that one is 14 or 16 while the camera changes its mode.
`0x30f8cc8(2)` has the page on the screen drawn once more at any time, and the
interface calls it so that the new icon lights up at once.

**The list that the firmware keeps.** `0x5ed1fd8` describes the open page: its depth,
its number, its kind, and the place and item of its category. With each event
`0x610d870` works out the rows of the list with that number and keeps the counts at
`0x5ed8d70` and 28 bytes per row at `0x5ed2010`. `0x610de48` (counts) and `0x610df4c`
(one row) answer from there if they are asked for the same number; otherwise they work
it out again, about 700,000 instructions for one list. All three get the number from
`0x610d108`, and there the interface puts in the tab that shows the page.

**Settings.** `0x11f37a0(setting, 0)` reads one, `0x11f3778(setting, value, 0)`
writes it, and the firmware saves all of them when the camera is switched off.
Setting 41 belongs to a second display on top of other models
(`UI_SETP_DOTLCD_POWOFF_SUB_DISPLAY_SELECT_TOP_STILL`). The interface keeps its
own byte there and marks it with `0xa0` in the upper half.

**The live picture is shown before the menus' layer.** Each display controller
(LCD `0xff9a0000`, viewfinder `0xff990000`) has its layers in the register at
`+0x008`: bits 0, 4, 8 and 12 the live picture, bits 16 and 20 what the firmware
draws. `0x1553d58` writes it for every picture. At start-up the live picture
comes on 0.1 s earlier in the emulator, and visibly earlier on the camera.
`hook_planes` in `entry.S` holds it back until the splash screen is there, for
240 pictures at most.

**Switching off.** The firmware sets `0x2a2c8dc` (`boPowKeyStatus` in its log)
when the switch is turned off and `0x2a2c8d8` (`boAutoPowOffStatus`) when the
camera goes off by itself, in the emulator 80 ms after the switch. The power
goes 1.6 s after the switch, and the last picture is drawn at about 0.9 s. In
between the screen is dark, except for about 50 ms of the page "Sensor
cleaning", if the camera is set to clean the sensor when it is switched off. The
number of what is drawn is at `0x5f8dfb8`: 712 is the dark screen, 717 that page.
`0x64f21b8`, called from `0x609196c`, finishes every picture. An element added
just before that call appears in the same picture (`bye.h`).

**Staying on.** For each key that it gets, the firmware starts its clocks anew:
`0x2f42110` the one that switches the camera off, `0x2f42524` and `0x2f42394` those
that dim the screen. A key that the interface handles alone, such as the stick on the
start page since version 1.1.11, never gets there. So 1.1.11 and 1.1.12 could switch
off while somebody was going through the categories. `key()` now calls the three itself.

**Storing and cleaning.** Each number of what is drawn has 64 bytes at
`0x651e5f0 + 64 * number`; the first word is the function that draws it. The
window "Storing" comes from `0x61b294c` or `0x61b2e68`, under nine numbers from
201 to 247. A photo with clarity other than 0 shows it. Then 208, a black screen,
follows for about 0.4 s in the emulator. When the sensor is cleaned from the
menu, 717 is followed by the firmware's dark screen 712 and by 714. `0x609a234`
draws the wheel of dots on top of any of them (`busy.h`).

**Frames over the live picture.** `0x64f4dfc` puts a frame on a list, and
`0x159dea8` turns it into an outline: letters for the steps (`M` move, `L` line,
`C` curve, `E` close) and a row of floats, 8 for line width and colours, one for
the number of steps, then the points. Kind 0 is a whole frame, kind 1 only its
corners. The colour that counts is not the one in the outline but in the block
of the line, at `+0x18` (`frames.h`).

**Text has a greatest size.** In the viewfinder, which has 1.6 times as many
pixels, a text 102 pixels high is left out without a message. One of 96 is drawn.

**One function draws everything.** `0x6094410` gets each element, 0x68 bytes:

| Offset           | Meaning                                                      |
| ---------------- | ------------------------------------------------------------ |
| `+0x08`          | image or text number, `0xff000000` for a rectangle           |
| `+0x10`          | pointer to a string                                          |
| `+0x18`          | kind: 13 image or rectangle, 14 full screen, 15 and up texts |
| `+0x1c`, `+0x1e` | position                                                     |
| `+0x24`, `+0x26` | width and height                                             |
| `+0x48`          | layer; 1 is in front                                         |
| `+0x4c`          | opacity, blue, green, red                                    |

Text is measured at `0x64f921c` and drawn into a buffer at `0x64f92fc`. The
focus frame has its own path, `0x64f4dfc`.

**Menu state.** The structure at `0x263ef30` holds the page (`[2]`), the row
(`[3]`), the visible row (`[4]`) and the rows scrolled away (`[6]`). Opening a
page (`0x2dd4c9c`) asks `0x303d07c` for the row remembered for it; the answer
`0x7ffffffe` means none.

**Menu pages.** A page is 0x38 bytes: number, kind, setting, then at `+0x18` its
parent, at `+0x20` its items and at `+0x28` their names. An item is 16 bytes, a
number and the page behind it. The number `0x7ffffffe` without a page ends the
list. Two tables lead to the pages, by number (`0x193e1e0`) and by entry
(`0x1db2460`).

- There are three menus with a root each: photo `0x19dfc18`, movie `0x194d270`
  and playback `0x1967088`. Each has its own Setup page, and all three share one
  list of items. A shorter list for the photo menu therefore needs to be put
  back for the other two.
- The categories from Image to Movie are one part of the menu, Setup and Network
  the second, which is loaded on the way there. An item opens nothing while the
  other part is loaded.
- The pages in `0x19…` are read-only for code that runs later, those from
  `0x1db5000` on are writable. `simple.h` changes the second kind in place and
  gives the firmware copies of the first.
- Down at the end of a page of Setup goes on to the next page in Setup's list.
- The firmware finds the selected row again by its item. Two rows with the same
  item are therefore one row to it.

**The remembered category exists twice.** `0x297b9b4` holds the category the
menu opens with. The firmware restores it now and then from a second copy of the
settings at `0x284cae8`, also between the key press and the opening. Changing
only the first works most of the time.

**Movie mode.** The drive mode at `0x29e5bc0` is `0x2d`. The flag at
`0x2a89c24` changes only when the movie menu opens.

**Editing C1 to C7.** The settings of a place are the category pages again, so
whatever changes their lists changes them there too. `0x2a85a7c` tells that a
place is open: it is set 260 ms before the page opens and goes back as soon as
the place is left, up to 300 ms before its page is gone. `0x2a89c10` looks like
the same mark but is not: when the shutter button closes the menu it stays 1,
and the next time the place opens it is 0. The
page of a place is `0x1912ea0`, the list of the seven is `0x19922e8`. A place
has the first three categories only; the key down after the last row of Photo
opens the start page without any entry.

**Keys.** `0x15fcf20`, called from `0x30f91dc`, gets each key: 60 up, 62 right,
64 down, 66 left, plus `0x400` while held and `0x800` when released.

## Files

| File                                          | Contents                                           |
| --------------------------------------------- | -------------------------------------------------- |
| `build.py`                                    | hooks, palette, two-pass link, the patch           |
| `entry.S`, `menu.c`                           | entries from the firmware, menu, keys              |
| `start.h`, `accent.h`, `change.h`             | start page, accent colour, moving the selection    |
| `menu.json`, `menu.py`, `simple.h`            | what the simple menu shows, its tables, its pages  |
| `list.h`, `values.h`, `sliders.h`, `wheels.h` | rows, their values, and the choices                |
| `keyboard.h`                                  | text entry                                         |
| `photo.h`, `movie.h`, `info.h`, `quick.h`     | live view, movies, information display, quick menu |
| `movie_list.h`, `grid.h`, `focus_area.h`      | movie settings, access points, focus area          |
| `playback.h`, `film.h`, `fade.h`              | playback, films and splash screen, transitions     |
| `receive.c`, `receive.h`, `update.h`          | a new version from an app, and its page            |
| `parts.py`, `test_parts.py`                   | the parts of such a version, for tests             |
| `bye.h`, `busy.h`                             | the goodbye, storing a photo, cleaning the sensor  |
| `frames.h`                                    | focus and subject frames over the live picture     |
| `text.c`, `font.py`, `font.generated.h`       | the type renderer and its outlines                 |
| `brand.h`, `mark.py`                          | the mark, its outlines and the version             |
| `icons.py`, `images.py`, `names.py`           | generators for icons, image numbers and word lists |
| `core.c`, `core.h`                            | whether the interface is there at all              |
| `toolkit.h`, `element.h`                      | colours, elements, own texts                       |
| `unpack.c`, `interface.ld`                    | LZMA and the memory layout                         |
| [`install/`](install/)                        | cards to try and to install it without a compiler  |

The splash screen says Furez, the name of the project this comes from. It is
drawn in `film.h`.

## Check it

```sh
python3 research/xe5-112-interface/test_interface.py
```

The tests need no firmware. Those that build are skipped without clang and
`ld.lld`. The check of `font.generated.h` needs fontTools and
`Geist-variable.ttf` (SHA-256
`73894e0448cae90a92b6c2f8732b7bb9acb7b94c418bff559dad4a18e1de9659`) beside it.

`build.py --log` adds a ring of the last keys and pages at `0xf40e80`, for the
emulator's memory dumps.

To compare a page with the firmware's own, write `0xffffffff` to `data_state`
(its address is in `work/interface.elf`): the interface stops drawing until the
next start.

The emulator's `hypervisor` engine sometimes stops responding when the menu
moves from Setup to Movie. The firmware's own menu did the same in 6 of 18 runs.
The `unicorn` engine did not.

## Credit

Geist is by the Geist Project Authors, under the SIL Open Font License 1.1
([`Geist-OFL.txt`](Geist-OFL.txt)); `font.generated.h` contains its outlines and
stays under that license.

The mark is the letter ƒ of
[Newsreader](https://github.com/productiontype/Newsreader) Italic by the
Newsreader Project Authors, under the same license
([`Newsreader-OFL.txt`](Newsreader-OFL.txt)); `mark.py` contains its outlines and
stays under that license.
