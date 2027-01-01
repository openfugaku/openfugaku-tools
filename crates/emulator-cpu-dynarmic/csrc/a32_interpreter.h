#pragma once
// Runs single A32 instructions without translating them: the few entries left
// before a budget's end, and a resume point inside a block that no block
// starts at yet. It knows only instructions whose whole effect is on the
// general registers, the NZCV flags and RAM the inline page table admits, and
// refuses every other one before any effect. The JIT runs those.
#include <array>
#include <atomic>
#include <bit>
#include <cstdint>
#include <cstring>

/// `Memory` maps a guest span inside one page to host memory for a native
/// load (`read`) or store (`write`), or gives null.
template<typename Memory>
class A32Interpreter {
public:
    A32Interpreter(std::array<std::uint32_t, 16>& registers, std::uint32_t cpsr, const Memory& memory)
        : r(registers), nzcv(cpsr & 0xf0000000), memory(memory) {}

    std::uint32_t Flags() const { return nzcv; }

    /// Execute `w` at R15 and advance R15. False: refused, nothing changed.
    bool Execute(std::uint32_t w) {
        const std::uint32_t condition = w >> 28;
        if (condition == 15) {
            // DSB and DMB: device models may share RAM with other host threads.
            const bool barrier = (w & ~15u) == 0xf57ff040 || (w & ~15u) == 0xf57ff050;
            if (barrier) std::atomic_thread_fence(std::memory_order_seq_cst);
            return barrier && Next();
        }
        const bool pass = condition == 14 || Passes(condition);
        switch ((w >> 25) & 7) {
        case 0:
            if ((w & 0x90) == 0x90) return (w & 0x60) != 0 ? ExtraTransfer(w, pass) : Multiply(w, pass);
            if ((w & 0x01900000) == 0x01000000) return Miscellaneous(w, pass);
            return DataProcessing(w, pass);
        case 1:
            if ((w & 0x01900000) == 0x01000000) return MoveHalf(w, pass);
            return DataProcessing(w, pass);
        case 2:
            return Transfer(w, pass);
        case 3:
            return (w & 0x10) != 0 ? Media(w, pass) : Transfer(w, pass);
        case 4:
            return Multiple(w, pass);
        case 5:
            return Branch(w, pass);
        default:
            return false;
        }
    }

private:
    static constexpr std::uint32_t N = 1u << 31, Z = 1u << 30, C = 1u << 29, V = 1u << 28;

    std::array<std::uint32_t, 16>& r;
    std::uint32_t nzcv;
    const Memory& memory;

    static std::uint32_t Field(std::uint32_t w, unsigned at) { return (w >> at) & 15; }
    std::uint32_t Operand(std::uint32_t reg) const { return reg == 15 ? r[15] + 8 : r[reg]; }
    bool Next() {
        r[15] += 4;
        return true;
    }

    bool Passes(std::uint32_t condition) const {
        const bool n = (nzcv & N) != 0, z = (nzcv & Z) != 0, c = (nzcv & C) != 0, v = (nzcv & V) != 0;
        bool holds = true;
        switch (condition >> 1) {
        case 0: holds = z; break;
        case 1: holds = c; break;
        case 2: holds = n; break;
        case 3: holds = v; break;
        case 4: holds = c && !z; break;
        case 5: holds = n == v; break;
        case 6: holds = n == v && !z; break;
        default: break;
        }
        return holds != ((condition & 1) != 0);
    }

    struct Shifted {
        std::uint32_t value;
        bool carry;
    };
    /// A shift by an immediate amount, with the encoding's special zeros.
    Shifted ShiftImmediate(std::uint32_t value, std::uint32_t type, std::uint32_t amount) const {
        const bool carry = (nzcv & C) != 0;
        switch (type) {
        case 0:
            if (amount == 0) return {value, carry};
            return {value << amount, ((value >> (32 - amount)) & 1) != 0};
        case 1:
            if (amount == 0) return {0, (value >> 31) != 0};
            return {value >> amount, ((value >> (amount - 1)) & 1) != 0};
        case 2:
            if (amount == 0) return {static_cast<std::uint32_t>(static_cast<std::int32_t>(value) >> 31), (value >> 31) != 0};
            return {static_cast<std::uint32_t>(static_cast<std::int32_t>(value) >> amount), ((value >> (amount - 1)) & 1) != 0};
        default:
            if (amount == 0) return {(std::uint32_t{carry} << 31) | (value >> 1), (value & 1) != 0};
            return {std::rotr(value, static_cast<int>(amount)), ((value >> (amount - 1)) & 1) != 0};
        }
    }
    Shifted ShiftRegister(std::uint32_t value, std::uint32_t type, std::uint32_t amount) const {
        if (amount == 0) return {value, (nzcv & C) != 0};
        if (type == 3) {
            const std::uint32_t turn = amount & 31;
            return turn == 0 ? Shifted{value, (value >> 31) != 0} : ShiftImmediate(value, 3, turn);
        }
        if (amount < 32) return ShiftImmediate(value, type, amount);
        if (type == 2) return ShiftImmediate(value, 2, 0);
        const bool last = amount == 32 && (type == 0 ? (value & 1) != 0 : (value >> 31) != 0);
        return {0, last};
    }

    bool DataProcessing(std::uint32_t w, bool pass) {
        const std::uint32_t op = (w >> 21) & 15, rn = Field(w, 16), rd = Field(w, 12);
        const bool set_flags = (w & (1 << 20)) != 0, test = (op & 12) == 8, moves = op == 13 || op == 15;
        // A write to the PC interworks or returns from an exception.
        if (test ? rd != 0 : rd == 15) return false;
        if (moves && rn != 0) return false;
        Shifted second{};
        if ((w & (1 << 25)) != 0) {
            const std::uint32_t turn = 2 * Field(w, 8), value = std::rotr(w & 255, static_cast<int>(turn));
            second = {value, turn == 0 ? (nzcv & C) != 0 : (value >> 31) != 0};
        } else if ((w & 0x10) == 0) {
            second = ShiftImmediate(Operand(w & 15), (w >> 5) & 3, (w >> 7) & 31);
        } else {
            const std::uint32_t rm = w & 15, rs = Field(w, 8);
            if (rm == 15 || rs == 15 || rn == 15) return false;
            second = ShiftRegister(r[rm], (w >> 5) & 3, r[rs] & 255);
        }
        if (!pass) return Next();
        const std::uint32_t a = Operand(rn), b = second.value, carry_in = (nzcv & C) != 0 ? 1 : 0;
        std::uint32_t result = 0;
        bool carry = second.carry, overflow = (nzcv & V) != 0;
        const auto add = [&](std::uint32_t x, std::uint32_t y, std::uint32_t c) {
            const std::uint64_t sum = std::uint64_t{x} + y + c;
            result = static_cast<std::uint32_t>(sum);
            carry = (sum >> 32) != 0;
            overflow = ((~(x ^ y) & (x ^ result)) >> 31) != 0;
        };
        switch (op) {
        case 0: case 8: result = a & b; break;
        case 1: case 9: result = a ^ b; break;
        case 2: case 10: add(a, ~b, 1); break;
        case 3: add(~a, b, 1); break;
        case 4: case 11: add(a, b, 0); break;
        case 5: add(a, b, carry_in); break;
        case 6: add(a, ~b, carry_in); break;
        case 7: add(~a, b, carry_in); break;
        case 12: result = a | b; break;
        case 13: result = b; break;
        case 14: result = a & ~b; break;
        default: result = ~b; break;
        }
        if (!test) r[rd] = result;
        if (set_flags) nzcv = (result & N) | (result == 0 ? Z : 0) | (carry ? C : 0) | (overflow ? V : 0);
        return Next();
    }

    bool MoveHalf(std::uint32_t w, bool pass) {
        const std::uint32_t rd = Field(w, 12), half = ((w >> 4) & 0xf000) | (w & 0xfff);
        if ((w & 0x0fffffff) == 0x0320f000) return Next(); // NOP
        if ((w & 0x0fb00000) != 0x03000000 || rd == 15) return false;
        if (pass) r[rd] = (w & (1 << 22)) != 0 ? (r[rd] & 0xffff) | (half << 16) : half;
        return Next();
    }

    bool Miscellaneous(std::uint32_t w, bool pass) {
        const std::uint32_t rm = w & 15;
        if ((w & 0x0fff0ff0) == 0x016f0f10) { // CLZ
            const std::uint32_t rd = Field(w, 12);
            if (rd == 15 || rm == 15) return false;
            if (pass) r[rd] = static_cast<std::uint32_t>(std::countl_zero(r[rm]));
            return Next();
        }
        const bool link = (w & 0x0ffffff0) == 0x012fff30; // BLX
        if (!link && (w & 0x0ffffff0) != 0x012fff10) return false; // BX
        if (rm == 15) return false;
        if (!pass) return Next();
        const std::uint32_t target = r[rm];
        if ((target & 3) != 0) return false;
        if (link) r[14] = r[15] + 4;
        r[15] = target;
        return true;
    }

    bool Multiply(std::uint32_t w, bool pass) {
        if ((w & 0x0f000000) != 0) return false;
        const std::uint32_t high = Field(w, 16), low = Field(w, 12), rs = Field(w, 8), rm = w & 15;
        const std::uint32_t op = (w >> 21) & 7;
        const bool set_flags = (w & (1 << 20)) != 0;
        if (high == 15 || rs == 15 || rm == 15) return false;
        if (op < 4) {
            // MUL, MLA and MLS put their result in the high field.
            if (op == 2 || (op == 3 && set_flags) || (op == 0 ? low != 0 : low == 15)) return false;
            if (!pass) return Next();
            const std::uint32_t product = r[rm] * r[rs];
            const std::uint32_t result = op == 0 ? product : op == 1 ? r[low] + product : r[low] - product;
            r[high] = result;
            if (set_flags) nzcv = (nzcv & (C | V)) | (result & N) | (result == 0 ? Z : 0);
            return Next();
        }
        if (low == 15 || low == high) return false;
        if (!pass) return Next();
        std::uint64_t result = op < 6 ? std::uint64_t{r[rm]} * r[rs]
                                      : static_cast<std::uint64_t>(std::int64_t{static_cast<std::int32_t>(r[rm])} * static_cast<std::int32_t>(r[rs]));
        if ((op & 1) != 0) result += std::uint64_t{r[high]} << 32 | r[low];
        r[low] = static_cast<std::uint32_t>(result);
        r[high] = static_cast<std::uint32_t>(result >> 32);
        if (set_flags) nzcv = (nzcv & (C | V)) | (r[high] & N) | (result == 0 ? Z : 0);
        return Next();
    }

    bool Media(std::uint32_t w, bool pass) {
        const std::uint32_t rn = Field(w, 16), rd = Field(w, 12), rm = w & 15;
        const std::uint32_t extend = w & 0x0ff003f0;
        if (extend == 0x06a00070 || extend == 0x06b00070 || extend == 0x06e00070 || extend == 0x06f00070) {
            if (rd == 15 || rm == 15) return false;
            if (!pass) return Next();
            const std::uint32_t turned = std::rotr(r[rm], static_cast<int>(8 * ((w >> 10) & 3)));
            const bool half = (w & (1 << 20)) != 0, zeros = (w & (1 << 22)) != 0;
            const std::uint32_t value = zeros ? turned & (half ? 0xffff : 0xff)
                : half ? static_cast<std::uint32_t>(static_cast<std::int16_t>(turned))
                       : static_cast<std::uint32_t>(static_cast<std::int8_t>(turned));
            r[rd] = value + (rn == 15 ? 0 : r[rn]);
            return Next();
        }
        const std::uint32_t reverse = w & 0x0fff0ff0;
        if (reverse == 0x06bf0f30 || reverse == 0x06bf0fb0 || reverse == 0x06ff0fb0) { // REV, REV16, REVSH
            if (rd == 15 || rm == 15) return false;
            if (!pass) return Next();
            const std::uint32_t pairs = ((r[rm] & 0x00ff00ff) << 8) | ((r[rm] >> 8) & 0x00ff00ff);
            r[rd] = reverse == 0x06bf0f30 ? std::rotr(pairs, 16)
                  : reverse == 0x06bf0fb0 ? pairs : static_cast<std::uint32_t>(static_cast<std::int16_t>(pairs));
            return Next();
        }
        const std::uint32_t field = w & 0x0fe00070;
        const std::uint32_t last = (w >> 16) & 31, first = (w >> 7) & 31;
        if (field == 0x07e00050 || field == 0x07a00050) { // UBFX, SBFX
            if (rd == 15 || rm == 15 || first + last > 31) return false;
            if (!pass) return Next();
            const std::uint32_t top = r[rm] << (31 - last - first);
            r[rd] = field == 0x07e00050 ? top >> (31 - last)
                                        : static_cast<std::uint32_t>(static_cast<std::int32_t>(top) >> (31 - last));
            return Next();
        }
        if (field == 0x07c00010) { // BFI, BFC
            if (rd == 15 || last < first) return false;
            if (!pass) return Next();
            const std::uint32_t mask = (~std::uint32_t{0} >> (31 - (last - first))) << first;
            r[rd] = (r[rd] & ~mask) | (rm == 15 ? 0 : (r[rm] << first) & mask);
            return Next();
        }
        if ((w & 0x0fd0f0f0) == 0x0710f010) { // SDIV, UDIV: the quotient goes to the high field
            const std::uint32_t divisor = Field(w, 8);
            if (rn == 15 || divisor == 15 || rm == 15) return false;
            if (!pass) return Next();
            const std::uint32_t a = r[rm], b = r[divisor];
            if (b == 0) {
                r[rn] = 0;
            } else if ((w & (1 << 21)) != 0) {
                r[rn] = a / b;
            } else {
                r[rn] = static_cast<std::uint32_t>(std::int64_t{static_cast<std::int32_t>(a)} / static_cast<std::int32_t>(b));
            }
            return Next();
        }
        return false;
    }

    template<typename T>
    static T Load(const std::uint8_t* from) {
        T value;
        std::memcpy(&value, from, sizeof(value));
        return value;
    }

    bool Transfer(std::uint32_t w, bool pass) {
        const std::uint32_t rn = Field(w, 16), rt = Field(w, 12);
        const bool pre = (w & (1 << 24)) != 0, up = (w & (1 << 23)) != 0, byte = (w & (1 << 22)) != 0;
        const bool write = (w & (1 << 21)) != 0, load = (w & (1 << 20)) != 0, update = !pre || write;
        // P = 0 with W = 1 is an unprivileged access.
        if ((!pre && write) || (update && (rn == 15 || rn == rt)) || (rt == 15 && (!load || byte))) return false;
        std::uint32_t offset = w & 0xfff;
        if ((w & (1 << 25)) != 0) {
            if ((w & 15) == 15) return false;
            offset = ShiftImmediate(r[w & 15], (w >> 5) & 3, (w >> 7) & 31).value;
        }
        if (!pass) return Next();
        const std::uint32_t base = Operand(rn), moved = up ? base + offset : base - offset;
        const std::uint32_t address = pre ? moved : base;
        const std::size_t size = byte ? 1 : 4;
        if ((address & (size - 1)) != 0) return false; // the JIT checks SCTLR.A
        if (load) {
            const std::uint8_t* const from = memory.read(address, size);
            if (!from) return false;
            const std::uint32_t value = byte ? *from : Load<std::uint32_t>(from);
            if (rt == 15 && (value & 3) != 0) return false;
            r[15] += 4;
            if (update) r[rn] = moved;
            r[rt] = value;
            return true;
        }
        std::uint8_t* const to = memory.write(address, size);
        if (!to) return false;
        std::memcpy(to, &r[rt], size);
        if (update) r[rn] = moved;
        return Next();
    }

    bool ExtraTransfer(std::uint32_t w, bool pass) {
        const std::uint32_t rn = Field(w, 16), rt = Field(w, 12), rm = w & 15, kind = (w >> 5) & 3;
        const bool pre = (w & (1 << 24)) != 0, up = (w & (1 << 23)) != 0, immediate = (w & (1 << 22)) != 0;
        const bool write = (w & (1 << 21)) != 0, l = (w & (1 << 20)) != 0, update = !pre || write;
        const bool pair = !l && kind != 1, load = l || kind == 2;
        if ((!pre && write) || rt == 15 || (update && (rn == 15 || rn == rt))) return false;
        if (!immediate && (rm == 15 || Field(w, 8) != 0)) return false;
        if (pair && ((rt & 1) != 0 || rt == 14 || (update && rn == rt + 1)
                     || (load && !immediate && (rm == rt || rm == rt + 1)))) return false;
        const std::uint32_t offset = immediate ? ((w >> 4) & 0xf0) | rm : r[rm];
        if (!pass) return Next();
        const std::uint32_t base = Operand(rn), moved = up ? base + offset : base - offset;
        const std::uint32_t address = pre ? moved : base;
        const std::size_t size = pair ? 8 : l && kind == 2 ? 1 : 2;
        if ((address & (pair ? 3 : size - 1)) != 0) return false;
        if (load) {
            const std::uint8_t* const from = memory.read(address, size);
            if (!from) return false;
            if (update) r[rn] = moved;
            if (pair) {
                std::memcpy(&r[rt], from, 8);
            } else {
                r[rt] = kind == 1 ? Load<std::uint16_t>(from)
                      : kind == 2 ? static_cast<std::uint32_t>(static_cast<std::int8_t>(*from))
                                  : static_cast<std::uint32_t>(Load<std::int16_t>(from));
            }
            return Next();
        }
        std::uint8_t* const to = memory.write(address, size);
        if (!to) return false;
        std::memcpy(to, &r[rt], size);
        if (update) r[rn] = moved;
        return Next();
    }

    bool Multiple(std::uint32_t w, bool pass) {
        const std::uint32_t rn = Field(w, 16), list = w & 0xffff;
        const bool pre = (w & (1 << 24)) != 0, up = (w & (1 << 23)) != 0;
        const bool write = (w & (1 << 21)) != 0, load = (w & (1 << 20)) != 0;
        // Bit 22 selects the user bank or an exception return.
        if ((w & (1 << 22)) != 0 || list == 0 || rn == 15 || (write && (list >> rn & 1) != 0)
            || (!load && (list >> 15) != 0)) return false;
        if (!pass) return Next();
        const std::uint32_t base = r[rn], bytes = 4 * static_cast<std::uint32_t>(std::popcount(list));
        if ((base & 3) != 0) return false;
        const std::uint32_t start = up ? base + (pre ? 4 : 0) : base - bytes + (pre ? 0 : 4);
        const std::uint32_t after = up ? base + bytes : base - bytes;
        if (load) {
            const std::uint8_t* from = memory.read(start, bytes);
            if (!from) return false;
            const bool jumps = (list >> 15) != 0;
            if (jumps && (Load<std::uint32_t>(from + bytes - 4) & 3) != 0) return false;
            if (!jumps) r[15] += 4;
            if (write) r[rn] = after;
            for (std::uint32_t left = list; left != 0; left &= left - 1, from += 4) {
                r[std::countr_zero(left)] = Load<std::uint32_t>(from);
            }
            return true;
        }
        std::uint8_t* to = memory.write(start, bytes);
        if (!to) return false;
        for (std::uint32_t left = list; left != 0; left &= left - 1, to += 4) {
            std::memcpy(to, &r[std::countr_zero(left)], 4);
        }
        if (write) r[rn] = after;
        return Next();
    }

    bool Branch(std::uint32_t w, bool pass) {
        if (!pass) return Next();
        const std::uint32_t pc = r[15];
        if ((w & (1 << 24)) != 0) r[14] = pc + 4;
        r[15] = pc + 8 + static_cast<std::uint32_t>(static_cast<std::int32_t>(w << 8) >> 6);
        return true;
    }
};
