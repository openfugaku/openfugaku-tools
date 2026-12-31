// Behind the loader's checking part in the block at flash 0x2d000 (SRAM 0xff831000): starts the interface from the
// camera's own flash, without a card. Entered from the stub at the setup's exit, x30 = back to it.
// Flash 0xf0060000: {magic, size, checksum, version}, then FUJIMOD.BIN, its name and its second piece. The loader's part
// at 0x990 checks the program (CRC, camera, every word it changes) and prepares the start; if anything is wrong with it
// or with the second piece, the camera starts as always.
.text
.global start
#define BINDING 0x54e0
start:
    stp x29,x30,[sp,#-64]!
    mov x29,sp
    stp x19,x20,[sp,#16]
    stp x21,x22,[sp,#32]
    stp x23,x24,[sp,#48]
    adrp x19,LOADER+BINDING
    add x19,x19,#(BINDING&0xfff)
    mov x0,x19
    bl  LOADER+0x11d4             // the lamps' pins
    mov w1,#1                     // green while it works
    mov w2,#0
    bl  lamp
    mov x20,#0xf0060000
    mov w21,#1                    // 1 no interface there
    ldr w0,[x20]
    ldr w1,=STORE_MARK
    cmp w0,w1
    b.ne fail
    mov w21,#2                    // 2 not complete
    ldr w22,[x20,#4]
    tst w22,#3
    b.ne fail
    sub w1,w22,#1
    mov w2,#0xfff0
    movk w2,#1,lsl #16
    cmp w1,w2
    b.hs fail
    ldr w23,[x20,#8]
    ldr x24,[x19,#0x190]          // the loader's place for the file
    add x9,x20,#16
    mov x10,x24
    mov w11,w22
    mov w12,#0
1:  ldr w16,[x9],#4
    str w16,[x10],#4
    ror w12,w12,#1
    add w12,w12,w16
    subs w11,w11,#4
    b.ne 1b
    dsb sy
    cmp w12,w23
    b.ne fail
    mov x0,x24
    mov w1,w22
    mov x2,x9
    add x3,x20,#0x20,lsl #12      // the end of the 128 KB for it
    bl  piece
    cbnz w0,fail
    mov x0,x19
    mov x1,x24
    mov w2,w22
    bl  LOADER+0x990
    cbz w0,done
    mov w21,w0                    // 3..9 by the loader
fail:
    mov w1,#0                     // red blinks: what was wrong
    mov w2,#1
    bl  lamp
    ldr w0,=200000
    bl  wait
    mov w1,#0
    mov w2,#0
    bl  lamp
    ldr w0,=200000
    bl  wait
    subs w21,w21,#1
    b.ne fail
done:
    mov w1,#0
    mov w2,#0
    bl  lamp
    ldp x19,x20,[sp,#16]
    ldp x21,x22,[sp,#32]
    ldp x23,x24,[sp,#48]
    ldp x29,x30,[sp],#64
    ret
#include "piece.S"
lamp:
    mov x0,x19
    b   LOADER+0x121c
wait:                             // w0 = microseconds, by the setup's own delay
    ldr x16,=DELAY
    br  x16
.ltorg
