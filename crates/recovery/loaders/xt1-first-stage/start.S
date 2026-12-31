/* Entry for the EXR II boot ROM's SD path.
 *
 * The ROM loads ffboot.bin to DRAM 0x40000000, writes 0xfff98008 = 2 (DRAM visible at 0),
 * clears the NZCV flags and does `mov pc, r0` with r0 = 0 (ROM 0x80002298..0x800022c0).
 * We arrive here at address 0 in SVC mode, IRQ/FIQ masked, MPU on, sp = 0xfff00f00.
 *
 * Until the jump to SRAM everything is PC-relative: the image is linked at its SRAM address.
 */
	.syntax unified
	.arm
	.section .entry, "ax"
	.global _start
_start:
	/* Keep the ROM's register state for the handoff. sp is the ROM's 0xfff00f00. */
	push	{r0-r12, lr}
	adr	r0, _start		/* where the ROM put us (0 via the DRAM alias) */
	ldr	r1, =_start		/* SRAM link address */
	ldr	r2, =_end
1:	ldr	r3, [r0], #4
	str	r3, [r1], #4
	cmp	r1, r2
	blo	1b
	ldr	r1, =__bss_start
	ldr	r2, =__bss_end
	mov	r3, #0
2:	cmp	r1, r2
	strlo	r3, [r1], #4
	blo	2b
	dsb
	mov	r0, #0
	mcr	p15, 0, r0, c7, c5, 0	/* ICIALLU: harmless with caches off */
	isb
	ldr	pc, =in_sram		/* leave the DRAM copy: ffmain.bin will overwrite it */
in_sram:
	ldr	r0, =saved_sp
	str	sp, [r0]
	bl	stage1_main		/* returns only on success */

	.global handoff
handoff:
	/* Restore exactly what the ROM handed us and enter the image like the ROM does. */
	ldr	r0, =saved_sp
	ldr	sp, [r0]
	pop	{r0-r12, lr}		/* sp back to the ROM's value, r0 = 0 */
	msr	CPSR_f, #0
	mov	pc, r0

	.ltorg

	.data
	.align	2
saved_sp:
	.word	0
