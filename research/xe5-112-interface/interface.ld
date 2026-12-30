ENTRY(_start)
/* .unpacked: the drawing code, type, icons and texts. unpack.c puts them at the first drawing into image 0xa97 of the
   firmware (a painted film canister, 0x8c41d8-0x8e9608): the interface draws no canisters, and the firmware loads its
   images only at start-up. The firmware maps 0x4000-0x1714000 in one piece, writable and executable, so this place has
   the same rights as the free area.
   .work: room of unpack.c, in the rest of the same image; the next image begins at 0x8e9608.
   .all: the free area with the entries, unpack.c, the changing data and, at its end, .unpacked packed. The addresses
   do not depend on the length of the packed stream. */
SECTIONS {
  . = 0x8c5000;
  .unpacked : { *menu.o(.text*) *install.o(.text*) *text.o(.text*) *(.rodata*) . += 4; . = ALIGN(256); }
  data_end = .;
  .work (NOLOAD) : { *(.bss.work) }
  ASSERT(. <= 0x8e9608, "data too large")
  . = 0xf2d000;
  .all : { *(.text.start) *(.text*) *(.data*) . = ALIGN(8); *(.bss*) *(COMMON) . = ALIGN(8); *(.packed) }
  end = .;
  ASSERT(end <= LIMIT, "interface too large")
  /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) *(.ARM*) }
}
