ENTRY(_start)
/* .all: code and changing data in the free area, and .data packed: type, icons, texts. unpack.c puts them at the first drawing into image
   0xa97 of the firmware (a painted film canister, 0x8c41d8-0x8e9608): the interface draws no canisters, and the firmware loads its images
   only at start-up. */
SECTIONS { . = 0x8c5000; .constants : { *(.rodata*) . += 4; . = ALIGN(256); } data_end = .; ASSERT(data_end <= 0x8e9600, "data too large")
  . = 0xf2d000; .all : { *(.text.start) *(.text*) *(.data*) *(.packed) . = ALIGN(8); } .bss : { *(.bss*) *(COMMON) } end = .; ASSERT(end <= LIMIT, "interface too large") /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) *(.ARM*) } }
