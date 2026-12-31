// A new version of FUREZ that an app sends (receive.c), as far as its page needs it (update.h)
#pragma once
#include "element.h"
// LATER = put off, until the app asks again; SEEN = written, and the page is closed: the new version comes with the
// next start
enum { NO_UPDATE, OFFERED, WRITING, WRITTEN, NOT_WRITTEN, LATER, SEEN };
extern volatile int update_state;
extern volatile int update_away;                  // the page of a failed writing is closed; the state stays for the answer
extern volatile int update_traffic;               // an app has sent or asked something
extern volatile u32 update_done;                  // written so far, in %
extern u32 update_from, update_to, update_error;  // two versions, 0x10106 = 1.1.6, and what went wrong
extern u32 update_offers;                         // counts what was offered: each time the page is a new one
extern char update_name[];
void write_update(void);
u32 own_version(void);
