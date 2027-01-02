// Included by start.S and starter.S: puts the second piece of FUREZ.BIN, the packed data of the interface, to its place
// in RAM, where the core of the interface looks for it (../core.c). It has to be the piece that the program asks for: the
// last 16 bytes of the program's code repeat its mark, size and sum. A program without these 16 bytes has no second piece.
// x0 = the program (FUJIMOD.BIN) in RAM, w1 = its size; x2 = what follows the program in FUREZ.BIN, x3 = the end of that.
// Result: w0 = 0 good, 1 the piece is missing, damaged or from another version. Uses x0-x15.
piece:
    stp x29,x30,[sp,#-32]!
    mov x29,sp
    ldr x9,=SLOT
    str wzr,[x9]                  // whatever lay there before is not taken for it
    mov w15,#0                    // the result
    cmp w1,#0x58
    b.lo 8f
    sub w11,w1,#0x48
    ldr w10,[x0,#0x14]            // the length of the program's code
    tst w10,#3
    b.ne 8f
    cmp w10,#16
    b.lo 8f
    cmp w10,w11
    b.hi 8f
    add x4,x0,w10,uxtw
    add x4,x4,#0x38               // its last 16 bytes
    ldr w10,[x4]
    ldr w11,=PIECE_MARK
    cmp w10,w11
    b.ne 8f
    mov w15,#1
    add x5,x2,#28                 // behind the name, if there is one
    cmp x5,x3
    b.hi 8f
    ldr w10,[x2]
    ldr w11,=NAME_MARK
    cmp w10,w11
    csel x2,x5,x2,eq
    add x6,x2,#16
    cmp x6,x3
    b.hi 8f
    mov x10,#0
1:  ldr w11,[x2,x10]              // single 32-bit reads: this can be the flash itself
    ldr w12,[x4,x10]
    cmp w11,w12
    b.ne 8f
    add x10,x10,#4
    cmp x10,#16
    b.ne 1b
    ldr w7,[x4,#4]                // its size
    sub w10,w7,#1
    ldr w11,=SLOT_SIZE-16
    cmp w10,w11
    b.hs 8f
    tst w7,#3
    b.ne 8f
    add x10,x6,w7,uxtw
    cmp x10,x3
    b.hi 8f
    add x13,x9,#16
    mov w14,#0
2:  ldr w11,[x6],#4
    str w11,[x13],#4
    ror w14,w14,#1
    add w14,w14,w11
    subs w7,w7,#4
    b.ne 2b
    ldr w11,[x4,#8]
    cmp w14,w11
    b.ne 8f
    mov x10,#12                   // the head last, its mark at the very end
3:  ldr w11,[x4,x10]
    str w11,[x9,x10]
    subs x10,x10,#4
    b.pl 3b
    mov w15,#0
8:  str w15,[sp,#16]
    dsb sy
    mov x0,x9
    ldr x1,=SLOT_SIZE
    bl  LOADER+0x934              // from the data cache to memory
    ldr w0,[sp,#16]
    ldp x29,x30,[sp],#32
    ret
