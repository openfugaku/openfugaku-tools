/* The first stage runs from boot SRAM, between the ROM's data (ends 0xfff00648) and its stack (top 0xfff00f00). */
ENTRY(_start)
SECTIONS
{
	. = 0xfff00650;
	.text : { KEEP(*(.entry)) *(.text*) *(.rodata*) }
	.data : { *(.data*) }
	. = ALIGN(4);
	_end = .;
	.bss : { __bss_start = .; *(.bss* COMMON) . = ALIGN(4); __bss_end = .; }
	/DISCARD/ : { *(.ARM.exidx*) *(.ARM.attributes) *(.comment) }
}
/* Keep >= 0x188 bytes of stack below the 14 words start.S pushes at 0xfff00f00 (it used 0x168 in emulation). */
ASSERT(__bss_end <= 0xfff00d40, "first stage too large for boot SRAM")
