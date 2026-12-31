#include "core.h"
// Entries from the firmware. Only this file, core.c and unpack.c lie ready in the free area. Everything else has to be
// unpacked first, so each entry asks whether it is there; if not, the camera goes on by itself. Then follows the
// instruction that the entry replaced.
.macro if_missing otherwise
    adrp x9,data_state
    ldr w9,[x9,:lo12:data_state]
    cmp w9,#0
    b.gt 9f
    b \otherwise
9:  isb                       // this core must not use older instructions of the unpacked area
.endm
// The page of the installing card (install/) draws nothing any more once it is closed.
.macro if_page_closed otherwise
#ifdef INSTALL
    adrp x9,splash_on
    ldr w9,[x9,:lo12:splash_on]
    cbz w9,\otherwise
#endif
.endm
.section .text.start,"ax"
.global _start
_start:                       // 0x6094410, the drawing function; x0 = element
    stp x29,x30,[sp,#-80]!
    mov x29,sp
    stp x0,x1,[sp,#16]
    stp x2,x3,[sp,#32]
    stp x4,x5,[sp,#48]
    stp x6,x7,[sp,#64]
    bl  ensure_data
    mov x9,x0
    ldr x0,[sp,#16]
    cbz x9,0f
    isb
    ldr x1,[sp,#8]            // where the firmware called from
    bl  interface
0:  mov x9,x0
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
.global hook_text             // 0x64f31e0(x0 = number, w1 = line): the text with this number; ours are in our memory
hook_text:
    mov x10,#FIRST_TEXT
    sub x10,x0,x10
    cmp x10,#TEXTS
    b.hs text_firmware
    if_missing text_firmware
    adrp x0,texts
    add x0,x0,:lo12:texts
    add x10,x10,x10,lsl #5
    add x0,x0,x10,lsl #1
    ret
text_firmware:
    stp x29,x30,[sp,#-16]!
    b   text_continue           // 0x64f31e4
.global hook_measure          // 0x64f921c(x0 = text, x1 = output, w2)
hook_measure:
    if_missing measure_firmware
    if_page_closed measure_firmware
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
    if_missing render_firmware
    if_page_closed render_firmware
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
    if_missing key_firmware
    b key
.global send_key
send_key:
    b key_firmware          // 0x15fcf20
.global hook_focus_frame          // 0x64f4dfc draws the focus frame: not while the splash screen is up
hook_focus_frame:
    adrp x9,splash_on
    ldr w9,[x9,:lo12:splash_on]
#ifndef INSTALL
    adrp x10,update_shown     // nor while the page of an update is
    ldr w10,[x10,:lo12:update_shown]
    orr w9,w9,w10
#endif
    cbz w9,3f
    mov w0,#0
    ret
3:  stp x29,x30,[sp,#-0x70]!
    b   focus_frame_continue         // 0x64f4e00
.global hook_planes           // replaces bl 0x9ed80 at 0x1553d58: x0 = register, w1 = the planes the display shows
hook_planes:                  // At the start the firmware shows the live picture before its first drawing. Until the
    adrp x9,splash_on         // drawing (bits 16 and 20) is there with the splash screen, the live picture (bits 0, 4,
    ldr w9,[x9,:lo12:splash_on]     // 8 and 12) waits, at most for 240 pictures.
    cbz w9,4f
    mov w10,#0x110000
    tst w1,w10
    b.ne 4f
    mov w10,#0x1111
    tst w1,w10
    b.eq 4f
    adrp x9,planes_held
    ldr w11,[x9,:lo12:planes_held]
    cmp w11,#240
    b.hs 4f
    add w11,w11,#1
    str w11,[x9,:lo12:planes_held]
    bic w1,w1,w10
4:  b   write_register        // 0x9ed80
#ifndef INSTALL
.global hook_present          // 0x64f2068 puts the finished drawing on the screen
hook_present:
    if_missing present_firmware
    stp x29,x30,[sp,#-32]!
    mov x29,sp
    str x0,[sp,#16]
    bl  present
    ldr x0,[sp,#16]
    ldp x29,x30,[sp],#32
present_firmware:
    stp x29,x30,[sp,#-0x40]!
    b   present_continue         // 0x64f206c
.global hook_grid            // 0x64f3580 puts one part of a page on the screen (grid.h): x0-x3 = place, x5 = picture or text
hook_grid:
    if_missing grid_firmware
    stp x29,x30,[sp,#-80]!
    mov x29,sp
    stp x0,x1,[sp,#16]
    stp x2,x3,[sp,#32]
    stp x4,x5,[sp,#48]
    stp x6,x7,[sp,#64]
    mov x4,x5
    mov x5,x30
    bl  grid
    mov w9,w0
    ldp x0,x1,[sp,#16]
    ldp x2,x3,[sp,#32]
    ldp x4,x5,[sp,#48]
    ldp x6,x7,[sp,#64]
    ldp x29,x30,[sp],#80
    cbnz w9,grid_firmware
    mov w0,#-1                // nothing drawn
    ret
grid_firmware:
    stp x29,x30,[sp,#-0x1e0]!
    b   grid_continue         // 0x64f3584
.global hook_motion        // replaces bl 0x6091d34 at 0x60c2d00
hook_motion:
    if_missing motion_firmware
    b motion
.global hook_finish       // replaces bl 0x64f21b8 at 0x609196c: x0 = the finished drawing, its last elements come now
hook_finish:
    if_missing finish_firmware
    stp x0,x30,[sp,#-16]!
    bl  goodbye
    ldp x0,x30,[sp],#16
    b   finish_firmware       // 0x64f21b8
.global hook_scene        // replaces bl 0x609efbc at 0x60a0138: w0 = number of the scene to draw
hook_scene:
    if_missing scene_firmware
    str x30,[sp,#-16]!
    bl  scene_instead
    ldr x30,[sp],#16
    b   scene_firmware        // 0x609efbc
.global hook_outline      // replaces bl 0x159dea8 at 0x159f4e8: the outline of a frame over the live picture
hook_outline:
    if_missing outline_firmware
    b   frame_outline
.global hook_wheel        // replaces bl 0x609a234 at 0x609e2a0 and 0x609f964: the wheel of dots while the camera is busy
hook_wheel:
    if_missing wheel_firmware
    str x30,[sp,#-16]!
    bl  hides_wheel
    ldr x30,[sp],#16
    cbnz w0,1b                // the ret above
    b   wheel_firmware        // 0x609a234
.global hook_step         // replaces bl 0x64f04ec at 0x64f21dc: one picture has been built
hook_step:
    if_missing step_firmware
    b step
.global hook_entry        // replaces bl 0x303d07c at 0x2dd4e5c: which entry of a page is selected
hook_entry:
    if_missing entry_firmware
    b remembered_entry
.global hook_end_page     // replaces bl 0x11f53c4 at 0x305bc14: does this page end the first part of the menu
hook_end_page:
    if_missing page_firmware
    b end_page
.global hook_end_category // replaces bl 0x11f5448 at 0x305ba14: the same in the category column
hook_end_category:
    if_missing category_firmware
    b end_category
.global hook_category     // replaces bl 0x11f50f8 at 0x11f52f4 and 0x11f570c: the category that a page belongs to
hook_category:
    if_missing category_off
    b category_of
category_off:
    str x30,[sp,#-16]!
    bl  stock_page
    ldr x30,[sp],#16
    b   category_of_firmware
.global hook_place        // replaces bl 0x11f4f64 at 0x11f52e8 and 0x11f5700: the place of that category in the list
hook_place:
    if_missing place_off
    b place_of
place_off:
    str x30,[sp,#-16]!
    bl  stock_page
    ldr x30,[sp],#16
    b   place_of_firmware
.global hook_origin       // replaces bl 0x11f3d20 at 0x11f5680: x19 = the page above the page x22, w0 = its number
hook_origin:
    if_missing origin_off
    stp x29,x30,[sp,#-16]!
    mov x0,x19
    mov x1,x22
    bl  origin_of
    mov x19,x0
    mov x22,x1
    ldr w0,[x19]
    ldp x29,x30,[sp],#16
    b   origin_firmware
origin_off:
    stp x0,x30,[sp,#-16]!
    mov x0,x22
    bl  stock_page
    mov x22,x0
    ldp x0,x30,[sp],#16
    b   origin_firmware
.global hook_search       // replaces bl 0x13f2abc at 0x2dc5888, 0x2dc5a80 and 0x2dc5e14: a page by number and setting
hook_search:
    if_missing search_firmware
    b page_with
.global hook_list_to_keep // replaces bl 0x610d108 at 0x610d870: the list whose rows are worked out and kept
hook_list_to_keep:
    if_missing list_firmware
    b list_to_keep
.global hook_list_kept    // replaces bl 0x610d108 at 0x610de5c and 0x610df68: the list that is kept
hook_list_kept:
    if_missing list_firmware
    b list_kept
.global hook_phone_reads  // 0x2fd0f20: may the phone have the settings now (w0 = 0), is the file it sent valid (1)
hook_phone_reads:
    if_missing 7f
    cbnz w0,7f
    stp x0,x30,[sp,#-16]!
    bl  menu_in_use
    mov w9,w0
    ldp x0,x30,[sp],#16
    cbz w9,7f
    ret                       // w0 = 0: not now
7:  stp x29,x30,[sp,#-0x20]!
    b   phone_reads_continue  // 0x2fd0f24
.global hook_phone_writes // 0x2fd0e34: may the phone send settings now
hook_phone_writes:
    if_missing 7f
    stp x29,x30,[sp,#-16]!
    bl  menu_in_use
    ldp x29,x30,[sp],#16
    cbz w0,7f
    mov w0,#0                 // not now
    ret
7:  stp x29,x30,[sp,#-0x10]!
    b   phone_writes_continue // 0x2fd0e38
.global hook_settings_in  // replaces bl 0x13f1cb8 at 0x11f3c38: is the settings file at x0 with w1 bytes valid
hook_settings_in:
    if_missing settings_in_firmware
    b settings_in
.global hook_settings_out // replaces bl 0x13f1ab8 at 0x11f3be8 and 0x13f27b4: packs the settings for a backup
hook_settings_out:
    if_missing settings_out_firmware
    b settings_out
#endif
#ifdef SMALL_CARD
// The small card starts the firmware that is installed in the camera. The starter changes only the first part of the
// program; the firmware loads the other two later, and their words are changed here, right after each is loaded.
.global hook_module       // replaces ret at 0x15b6a74: the part at 0x2d80000 is loaded; x0 = result
hook_module:                  // The interface decides here whether it runs; if not, no word is changed.
    stp x0,x30,[sp,#-16]!
    bl  data_at_start
    mov w9,w0
    ldp x0,x30,[sp],#16
    cbz w9,7f
    adrp x9,module_words
    add x9,x9,:lo12:module_words
    mov w10,#MODULE_WORDS
    b   apply
.global hook_overlay      // replaces bl 0x15fb82c at 0x15fa9e4: w0 = number of the overlay that is loaded
hook_overlay:
    if_missing overlay_firmware
    cmp w0,#2             // 0x6091000-0x69f0000
    b.eq 5f
    b   overlay_firmware  // 0x15fb82c
5:  str x30,[sp,#-16]!
    adrp x9,overlay_words
    add x9,x9,:lo12:overlay_words
    mov w10,#OVERLAY_WORDS
    bl  apply
    ldr x30,[sp],#16
    b   overlay_firmware  // 0x15fb82c
apply:                    // x9 = {address, stock, new}[w10]; keeps x0-x8. Changes nothing unless every word is stock.
    mov x11,x9
    mov w12,w10
5:  ldp w13,w14,[x11],#8
    ldr w15,[x13]
    cmp w14,w15
    b.ne 7f
    add x11,x11,#4
    subs w12,w12,#1
    b.ne 5b
6:  ldr w13,[x9],#8
    ldr w14,[x9],#4
    str w14,[x13]
    dc  cvau,x13
    subs w10,w10,#1
    b.ne 6b
    dsb ish
    ic  ialluis
    dsb ish
    isb
7:  ret
.balign 4
.global module_words
module_words: .space 12*MODULE_WORDS     // build.py fills both tables after linking
.global overlay_words
overlay_words: .space 12*OVERLAY_WORDS
#endif
// The end of the code: the packed data themselves (the page of the installing card), or mark, size and sum of the second
// piece that belongs to it (build.py). The start on the camera looks for them in the last 16 bytes.
.section .packed,"a"
#ifdef INLINE
.global data_packed
data_packed: .incbin PACKED
#else
.balign 16
.global piece
piece: .space 16
#endif
