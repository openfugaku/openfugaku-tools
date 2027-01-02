.syntax unified
.arm
.global flash_reader
.type flash_reader, %function
flash_reader:
    push {r4, lr}
    add  r4, pc, #0x34           @ r4 = 0x680040: request {1, source, size, destination}
    ldm  r4, {r0, r1, r2, r3}
    mov  r0, r3                  @ flash_read_wait(dest, src, size, 1)
    mov  r3, #1
    ldr  r12, literal
    blx  r12
    str  r0, [r4, #20]           @ result+4: status
    ldmib r4, {r1, r2, r3}       @ reload {source, size, destination} from request+4..12 (4-byte aligned)
    add  r12, r4, #28            @ r12 = result+12 (0x68005C, 4-byte aligned; avoids 4-mod-8 strd fault)
    stmia r12, {r1, r2, r3}      @ result+12..20: source, size, destination
    ldr  r0, [r4, #24]           @ result+8: call counter
    add  r0, r0, #1
    str  r0, [r4, #24]
    mov  r0, #0
    pop  {r4, pc}
@ 0x40: request (written by the host before every call)
    .space 16
@ 0x50: result {ok, status, calls, source, size, destination}
    .word 1
    .word 0
    .word 0
    .word 0
    .word 0
    .word 0
literal:
    .word 0xc51644
.size flash_reader, .-flash_reader
