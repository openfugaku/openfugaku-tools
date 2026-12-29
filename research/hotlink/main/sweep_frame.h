#ifndef HOTLINK_SWEEP_FRAME_H
#define HOTLINK_SWEEP_FRAME_H

/* One 32-byte clock sweep frame. That fits the FIFO at both ends, so a frame
 * needs no refill or drain while it is on the wire. Both ends build the same
 * bytes from the same four header fields.
 *
 * 0 'H', 1 test, 2 step, 3 frame, 4..29 pattern, 30..31 CRC-16/CCITT-FALSE
 * of the first 30 bytes, high byte first. */
enum { SWEEP_FRAME_BYTES = 32, SWEEP_FRAME_MAGIC = 'H' };

static inline unsigned int sweep_crc(const unsigned char *bytes, unsigned int count)
{
    unsigned int crc = 0xffff;
    for (unsigned int i = 0; i < count; ++i) {
        crc ^= (unsigned int)bytes[i] << 8;
        for (unsigned int bit = 0; bit < 8; ++bit)
            crc = ((crc << 1) ^ (crc & 0x8000 ? 0x1021 : 0)) & 0xffff;
    }
    return crc;
}

static inline void sweep_frame(unsigned char out[SWEEP_FRAME_BYTES], unsigned int test,
                               unsigned int step, unsigned int frame)
{
    out[0] = SWEEP_FRAME_MAGIC;
    out[1] = (unsigned char)test;
    out[2] = (unsigned char)step;
    out[3] = (unsigned char)frame;
    unsigned int x = 0x70000000u ^ (test << 16) ^ (step << 8) ^ frame;
    for (unsigned int i = 4; i < SWEEP_FRAME_BYTES - 2; ++i) {
        x = x * 1664525u + 1013904223u;
        out[i] = (unsigned char)(x >> 24);
    }
    unsigned int crc = sweep_crc(out, SWEEP_FRAME_BYTES - 2);
    out[30] = (unsigned char)(crc >> 8);
    out[31] = (unsigned char)crc;
}

/* Bits that differ from the expected frame, 0 to 256. */
static inline unsigned int sweep_bit_errors(const unsigned char *a, const unsigned char *b)
{
    unsigned int errors = 0;
    for (unsigned int i = 0; i < SWEEP_FRAME_BYTES; ++i)
        for (unsigned int x = a[i] ^ b[i]; x; x &= x - 1) ++errors;
    return errors;
}

#endif
