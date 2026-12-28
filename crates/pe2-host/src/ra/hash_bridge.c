#include "rc_hash.h"

/* rc_hash_psx opens track 1. Rust holds the disc for this synchronous call
 * and presents that track with INDEX 01 at logical sector zero. */
static void* RC_CCONV open_track(const char* path, uint32_t track, const rc_hash_iterator_t* iterator)
{
    (void)path;
    return (track == 1 || track == RC_HASH_CDTRACK_FIRST_DATA) ? iterator->userdata : NULL;
}

static uint32_t RC_CCONV first_sector(void* track)
{
    (void)track;
    return 0;
}

static void RC_CCONV close_track(void* track)
{
    (void)track;
}

int RC_CCONV pe2_ra_hash_psx(void* disc, rc_hash_cdreader_read_sector_handler read_sector, char hash[33])
{
    rc_hash_iterator_t iterator;
    int success;

    /* Only the extension is needed for format dispatch. No path conversion,
     * native file opens, or global reader registration. */
    rc_hash_initialize_iterator(&iterator, "disc.cue", NULL, 0);
    if (!iterator.path)
        return 0;

    iterator.userdata = disc;
    iterator.callbacks.cdreader.open_track_iterator = open_track;
    iterator.callbacks.cdreader.read_sector = read_sector;
    iterator.callbacks.cdreader.first_track_sector = first_sector;
    iterator.callbacks.cdreader.close_track = close_track;
    success = rc_hash_generate(hash, RC_CONSOLE_PLAYSTATION, &iterator);
    rc_hash_destroy_iterator(&iterator);
    return success;
}
