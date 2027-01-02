ENTRY(_start)
/* .all: the free area with the entries, core.c, unpack.c and the changing data.
   The unpacked data lie in two places that no language of the camera needs (build.py says why):
   .more, the words, in the free area behind the core. Behind them, from WORK, is the room of unpack.c.
   .unpacked: our own texts, which the firmware reads there, the drawing code, type and icons, in the 128 KB between the
   font of the menu and the firmware's first program part. The firmware maps 0x4000-0x1714000 in one piece, writable and
   executable, so this place has the same rights as the free area.
   Both places end with a marker; core.c looks for them at every drawing. */
SECTIONS {
  .all FREE_AREA : {
    *(.text.start) *(EXCLUDE_FILE(*menu.o *install.o *text.o *receive.o) .text* EXCLUDE_FILE(*menu.o *install.o *text.o *receive.o) .rodata*)
    *(.data*) . = ALIGN(8); *(.bss*) *(COMMON)
    . = ALIGN(. + 16, 256) - 16; *(.packed)
  }
  end = .;
  ASSERT(end <= MORE, "interface too large")
  .more MORE : {
    more_start = .;
    *menu.o(.rodata.str* .rodata.roomy .rodata.SMALL .rodata.GERMAN* .rodata.NAMES*)
    *receive.o(.rodata.roomy)
    . += 4; . = ALIGN(256);
  }
  more_end = .;
  ASSERT(. <= WORK, "words too large")
  .unpacked UNPACKED : {
    data_start = .;
    *(.rodata.texts) *(.text*) *(.rodata*)
    . += 4; . = ALIGN(256);
  }
  data_end = .;
  ASSERT(. <= UNPACKED_END, "data too large")
  /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) *(.ARM*) }
}
