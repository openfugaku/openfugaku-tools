// Entries from the firmware. Each one first runs the instruction it replaced.
.section .text.start,"ax"
.global _start
_start:                       // 0x6094410, the drawing function; x0 = element
    stp x29,x30,[sp,#-80]!
    mov x29,sp
    stp x0,x1,[sp,#16]
    stp x2,x3,[sp,#32]
    stp x4,x5,[sp,#48]
    stp x6,x7,[sp,#64]
    mov x1,x30
    bl  interface
    mov x9,x0
    ldp x2,x3,[sp,#32]
    ldp x4,x5,[sp,#48]
    ldp x6,x7,[sp,#64]
    ldp x0,x1,[sp,#16]
    ldp x29,x30,[sp],#80
    cbz x9,1f
    mov x0,x9
    sub sp,sp,#0x160
    b   draw_continue       // 0x6094414
1:  ret
.global draw_raw           // draw_raw(El*): the original drawing function, past our hook
draw_raw:
    sub sp,sp,#0x160
    b   draw_continue
.global hook_param           // 0x64f8e8c(x0 = text parameters): keep a copy, then go on
hook_param:
    adrp x9,text_param
    add x9,x9,:lo12:text_param
    mov x10,#0
2:  ldr w11,[x0,x10,lsl #2]
    str w11,[x9,x10,lsl #2]
    add x10,x10,#1
    cmp x10,#13
    b.ne 2b
    stp x29,x30,[sp,#-0x30]!
    b   param_continue          // 0x64f8e90
.global hook_measure          // 0x64f921c(x0 = text, x1 = output, w2)
hook_measure:
    stp x29,x30,[sp,#-48]!
    mov x29,sp
    stp x0,x1,[sp,#16]
    str x2,[sp,#32]
    bl  text_measure
    mov w9,w0
    ldp x0,x1,[sp,#16]
    ldr x2,[sp,#32]
    ldp x29,x30,[sp],#48
    cbz w9,measure_firmware
    mov w0,#1
    ret
.global measure_firmware
measure_firmware:
    stp x29,x30,[sp,#-0x30]!
    b   measure_continue         // 0x64f9220
.global hook_render           // 0x64f92fc(x0 = text, x1 = target, x2)
hook_render:
    stp x29,x30,[sp,#-48]!
    mov x29,sp
    stp x0,x1,[sp,#16]
    str x2,[sp,#32]
    bl  TEXT_RENDER
    mov w9,w0
    ldp x0,x1,[sp,#16]
    ldr x2,[sp,#32]
    ldp x29,x30,[sp],#48
    cbz w9,render_firmware
    mov w0,#1
    ret
.global render_firmware
render_firmware:
    sub sp,sp,#0x70
    b   render_continue          // 0x64f9300
.global hook_key           // replaces bl 0x15fcf20 at 0x30f91dc: x0 = {event, 0}
hook_key:
    b key
.global send_key
send_key:
    b key_firmware          // 0x15fcf20
.global hook_focus_frame          // 0x64f4dfc draws the focus frame: not while the splash screen is up
hook_focus_frame:
    adrp x9,splash_on
    ldr w9,[x9,:lo12:splash_on]
    cbz w9,3f
    mov w0,#0
    ret
3:  stp x29,x30,[sp,#-0x70]!
    b   focus_frame_continue         // 0x64f4e00
.global hook_present          // 0x64f2068 puts the finished drawing on the screen
hook_present:
    stp x29,x30,[sp,#-32]!
    mov x29,sp
    str x0,[sp,#16]
    bl  present
    ldr x0,[sp,#16]
    ldp x29,x30,[sp],#32
    stp x29,x30,[sp,#-0x40]!
    b   present_continue         // 0x64f206c
.global hook_motion        // replaces bl 0x6091d34 at 0x60c2d00
hook_motion:
    b motion
.global hook_step         // replaces bl 0x64f04ec at 0x64f21dc: one picture has been built
hook_step:
    b step
