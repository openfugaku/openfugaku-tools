PIXEL SHIFT

Merges the photos of a pixel-shift set from a Fujifilm X-T4 with FujiMod into
one picture with twice the width and height, 12480 x 8320. The pictures of a
focus stack are also put together into one that is sharp everywhere.

@BUILD@


WHAT YOU NEED

- An X-T4 with FujiMod and PIXEL SHIFT switched on: SHOOTING SETTING > PIXEL
  SHIFT in the camera's menu.
- The RAF files of the set, all 20 (or 8) of them. RAW RECORDING on the camera
  must be UNCOMPRESSED or LOSSLESS COMPRESSED. JPEGs can't be merged.
- About 2.5 GB of free memory. On the disk 0.5 GB per picture, and 5 GB that
  always stay free.
- A program that opens DNG files, such as Lightroom or Capture One.


OPENING IT THE FIRST TIME

The program isn't signed, so the computer warns you once.

Mac (macOS 11 or later, Apple silicon and Intel)
  1. Double-click pixel-shift. A message says that it was not opened. Choose
     Done, not Move to Trash.
  2. Open System Settings > Privacy & Security, scroll down to Security, and
     click Open Anyway next to pixel-shift.
  3. Confirm. A Terminal window opens: that is the program.

Windows (64-bit)
  1. Unzip the download first (right-click > Extract All).
  2. Double-click pixel-shift. If a blue window says that Windows protected your
     PC, click More info, then Run anyway.

Linux (64-bit Intel or AMD)
  Start it in a terminal: ./pixel-shift


MERGING

1. Drag the folder with the photos into the program's window and press Enter.
   A card in a card reader works, too.
2. It looks for sets, says what it found, and asks before it goes on if
   something is unclear.
3. A set takes a few minutes. The pictures go into a folder called Pixel Shift
   next to the photos. If the photos are on a card, it is in your Pictures
   folder.

Your photos are never changed, and no picture is ever overwritten. Everything
stays on your computer: the program doesn't use the network.

The pictures carry the date, the lens and, if your camera records them, your
name, the serial numbers and the place. Remove those before you share a
picture, if you want to.

In a terminal, "pixel-shift --help" lists the options. With photos named there,
the pictures go to Pixel Shift in your Pictures folder, unless --out says where.


HELP AND SOURCE

How it works, and the source code:
https://github.com/openfugaku/openfugaku-tools/tree/main/crates/pixel-shift

The program is free software under the GNU General Public License, version 2
(LICENSE.txt), without any warranty. The libraries in it: THIRD-PARTY.txt.
