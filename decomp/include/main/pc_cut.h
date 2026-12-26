#ifdef PC_PORT
#include "main/areas.h"
#include "main/stage.h"

extern int pc_cut_take(CdCmdEntry*);
extern void pc_cut_abort(void);
extern void pc_cut_wait(void);

static inline int pcCutSafe(CdCmdQueue* q)
{
    if (!gGameSession || gGameSession->eventState || gGameSession->cutsceneHold ||
        gDisplayState.control.flags.flipMode != DISPLAY_FLIP_HOLD ||
        q->scenePayloadAvailable || q->scenePayloadLoading || q->paceToSceneTiming ||
        q->sceneAudioMode || q->bootLoadActive || q->viewMovieSelected ||
        q->replacementEntry.cmd || q->activeRequest.phase != CD_COMMAND_PHASE_DISPATCH ||
        q->suspendNormalDispatch || gStageMusicLoadState != STAGE_MUSIC_LOAD_IDLE) return 0;
    return gGameSession->location.stage != GAME_STAGE_MINE_SHELTER ||
           (gGameSession->location.area != GAME_AREA_SHELTER_R48 &&
            gGameSession->location.area != GAME_AREA_SHELTER_B1_POD_SERVICE_GANTRY);
}
#endif
