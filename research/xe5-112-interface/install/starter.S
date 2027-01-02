// Two additions behind the starter of the small card (cards.py puts them into its marble_init.bin).
.text
#define FILE_OPEN 0x3f20     // (file, name, 1 = read) -> 0 = done
#define FILE_READ 0x4024     // (file, buffer, bytes, &read) -> 0 = done
#define CHECKSUM 0x2ac       // (address, bytes)
#define CLEAN 0x934          // (address, bytes): data cache to memory

// The starter has copied the setup from the flash (x26) to SRAM; w0 = its checksum, x19 = the starter's constants,
// x20 = its size. With the dials held the card always wins: a setup of ours loses its hook and its stub in SRAM, also
// one that was left half written. If Fujifilm's setup comes out, the card goes on; otherwise the camera starts as is.
.global installed_setup      // replaces ldr x1,[x19,#0x100] at 0x474
installed_setup:
    ldr x1,[x19,#0x100]      // the checksum of the setup as Fujifilm ships it
    cmp x1,w0,uxtw
    b.eq LOADER+0x480
    ldr x9,=HOOK
    ldr w10,=OLD_WORD
    str w10,[x9]
    ldr x9,=TAIL
    mov w10,#-1
1:  str w10,[x9],#4
    tst x9,#0x3ff
    b.ne 1b
    ldr x0,[x19,#0xf0]
    mov x1,x20
    bl  LOADER+CHECKSUM
    ldr x1,[x19,#0x100]
    cmp x1,w0,uxtw
    b.eq LOADER+0x480
    ldr x0,[x19,#0xf0]       // something else: once more as it is in the flash
    mov x9,#0
2:  ldr w10,[x26,x9]
    str w10,[x0,x9]
    add x9,x9,#4
    cmp x9,x20
    b.ne 2b
    b   LOADER+0x4b0

// The starter has read FUJIMOD.BIN and is about to check it. If the card also holds FUREZ.BIN, this copies it to two
// places in RAM where the page of the installing card looks for it. If the program needs a second piece, it is taken from
// there, too; without the right one the starter gets the size 0 for the program and refuses it. x23 = the starter's file,
// x22 = its buffer, [sp,#0x80] = its count of bytes read, x20 = the size of FUJIMOD.BIN; x19 and w24 are still needed,
// x25-x28 are not in use yet.
.global second_file          // replaces ldr x1,[x19,#0x190] at 0x6d0
second_file:
    ldr x27,=COPY0
    str wzr,[x27]            // nothing there yet
    mov x28,x27              // the end of a whole file
    mov x0,x23
    adr x1,name
    mov w2,#1
    bl  LOADER+FILE_OPEN
    cbnz w0,9f
    ldr x25,[x23,#0x10]      // its size
    sub x1,x25,#1
    ldr x2,=COPY_SIZE
    cmp x1,x2
    b.hs 9f
    tst x25,#3
    b.ne 9f
    mov x26,#0
1:  mov x0,x23
    mov x1,x22
    mov w2,#0x400
    add x3,sp,#0x80
    str wzr,[x3]
    bl  LOADER+FILE_READ
    cbnz w0,9f
    ldr w0,[sp,#0x80]
    cbz w0,9f
    tst w0,#3
    b.ne 9f
    sub w25,w25,w0
    ldr x9,=COPY0
    ldr x10,=COPY1
    mov x11,x22
2:  ldr w1,[x11],#4
    str w1,[x9,x26]
    str w1,[x10,x26]
    add x26,x26,#4
    subs w0,w0,#4
    b.ne 2b
    cbnz w25,1b
    ldr x0,=COPY0
    mov x1,x26
    bl  LOADER+CLEAN
    ldr x0,=COPY1
    mov x1,x26
    bl  LOADER+CLEAN
    add x28,x27,x26
9:  ldr x0,[x19,#0x190]
    mov w1,w20
    mov x2,x28
    mov x3,x28
    subs x4,x28,x27
    b.eq 3f
    sub x4,x4,#16
    ldr w9,[x27]
    ldr w10,=STORE_MARK
    cmp w9,w10
    b.ne 3f
    ldr w9,[x27,#4]          // the size of the program in it
    cmp x4,w9,uxtw
    b.lo 3f
    add x2,x27,#16
    add x2,x2,w9,uxtw
3:  bl  piece
    cmp w0,#0
    csel x20,x20,xzr,eq
    ldr x1,[x19,#0x190]
    b   LOADER+0x6d4
#include "piece.S"
name: .asciz "FUREZ.BIN"
.balign 4
.ltorg
