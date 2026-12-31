#ifndef GAMEPLAY_PC_MODES_H
#define GAMEPLAY_PC_MODES_H

// Normal and Replay both use mode zero. Bit 0 tracks initialisation and
// bits 1..5 are the visited stages. Mark only a fresh Replay in bit 6.
// Actual clears, ranks and shop history remain owned by the ending.
#ifdef PC_PORT
#define PC_FRESH_REPLAY 0x40
#define PC_REPLAY_START(s) ((s).gameMode == 0 && ((s).visitFlags & PC_FRESH_REPLAY))
#define PC_HAS_MODE(s) ((s).clearCount > 0 || (s).gameMode > 0 || PC_REPLAY_START(s))
#else
#define PC_HAS_MODE(s) ((s).clearCount > 0)
#endif

#endif
