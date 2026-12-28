// In the blank end of the setup (flash 0x2c4c0.., SRAM 0xff82bcc0): behind its variables, in a buffer that only a
// camera with serial NAND fills. The setup's isb before its jump into the firmware
// becomes a branch to here, by clearing bits only. Every core comes through; x30 = firmware entry, x0-x18 are free.
.text
.global stub
stub:
    mrs x0,MPIDR_EL1
    and x0,x0,#0xff
    cbnz x0,9f
    mov x9,#0xd000
    movk x9,#0xf002,lsl #16       // 0xf002d000: {magic, size, checksum, entry}, then the loader
    ldr w10,[x9]                  // single 32-bit reads: this is the flash itself
    ldr w11,[x9,#4]
    ldr w12,=BLOCK_MARK
    cmp w10,w12
    b.ne 9f
    sub w12,w11,#1
    mov w16,#0x7800
    cmp w12,w16
    b.hs 9f
    tst w11,#3
    b.ne 9f
    ldr w13,[x9,#8]
    ldr w14,[x9,#12]
    add x9,x9,#16
    mov x10,#0x1000
    movk x10,#0xff83,lsl #16      // 0xff831000
    mov x15,x10
    mov w12,#0
1:  ldr w16,[x9],#4
    str w16,[x15],#4
    ror w12,w12,#1
    add w12,w12,w16
    subs w11,w11,#4
    b.ne 1b
    cmp w12,w13
    b.ne 9f
    dsb sy
    ic  iallu
    dsb sy
    isb
    add x10,x10,x14
    stp x29,x30,[sp,#-16]!
    blr x10
    ldp x29,x30,[sp],#16
9:  isb
    ret
.ltorg
