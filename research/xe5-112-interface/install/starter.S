// Two additions behind the starter of the small card (cards.py puts them into its marble_init.bin).
.text
#define FILE_OPEN 0x30c8     // (file, name, 1 = read) -> 0 = done
#define FILE_READ 0x3194     // (file, buffer, bytes, &read) -> 0 = done
#define CHECKSUM 0x2ac       // (address, bytes)
#define CLEAN 0x7c4          // (address, bytes): data cache to memory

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

// The starter has read FUJIMOD.BIN. If the card also holds FUREZ.BIN, this copies it to two places in RAM where the page
// of the installing card looks for it. x23 = the starter's file, x24 = its buffer; w19 and x20-x21 are still needed.
.global second_file          // replaces b 0x5f8 at 0x6ec
second_file:
    mov x0,x23
    adr x1,name
    mov w2,#1
    bl  LOADER+FILE_OPEN
    cbnz w0,9f
    ldr w25,[x23,#0x10]      // its size
    sub w1,w25,#1
    ldr w2,=COPY_SIZE
    cmp w1,w2
    b.hs 9f
    tst w25,#3
    b.ne 9f
    mov x22,#0
1:  mov x0,x23
    mov x1,x24
    mov w2,#0x400
    add x3,sp,#0x5c
    str wzr,[x3]
    bl  LOADER+FILE_READ
    cbnz w0,9f
    ldr w0,[sp,#0x5c]
    cbz w0,9f
    tst w0,#3
    b.ne 9f
    sub w25,w25,w0
    ldr x9,=COPY0
    ldr x10,=COPY1
    mov x11,x24
2:  ldr w1,[x11],#4
    str w1,[x9,x22]
    str w1,[x10,x22]
    add x22,x22,#4
    subs w0,w0,#4
    b.ne 2b
    cbnz w25,1b
    ldr x0,=COPY0
    mov x1,x22
    bl  LOADER+CLEAN
    ldr x0,=COPY1
    mov x1,x22
    bl  LOADER+CLEAN
9:  b   LOADER+0x5f8
name: .asciz "FUREZ.BIN"
.balign 4
.ltorg
