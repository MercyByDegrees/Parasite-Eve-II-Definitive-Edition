#include <rc_client.h>
#include <rc_consoles.h>
#include <rc_api_runtime.h>

/* The Rust owner installs userdata just for the duration of each call into
 * rc_client. Never save that pointer in an asynchronous callback. */
extern uint32_t RC_CCONV pe2_ra_read(void*, uint32_t, uint8_t*, uint32_t);
extern void RC_CCONV pe2_ra_request(void*, const char*, const char*, const char*, rc_client_server_callback_t, void*);
extern void RC_CCONV pe2_ra_event(void*, int, const char*, const char*, uint32_t, uint32_t);

enum { LOGIN, LOADED, ERROR_EVENT, AWARDED, MEDIA_CHANGED, NOTICE, PENDING, UNSAVED, RETRYING, SYNCED, DUPLICATE };

/* Matches RC_CLIENT_ACHIEVEMENT_WARNING_ID in the pinned rc_client.c.
 * These are service notices, excluded from the core count by rcheevos. */
#define WARNING_ID 101000001u

static uint32_t RC_CCONV read_memory(uint32_t address, uint8_t* buffer, uint32_t count, rc_client_t* client)
{
    return pe2_ra_read(rc_client_get_userdata(client), address, buffer, count);
}

static void RC_CCONV request(const rc_api_request_t* req, rc_client_server_callback_t callback,
                             void* data, rc_client_t* client)
{
    pe2_ra_request(rc_client_get_userdata(client), req->url, req->content_type, req->post_data, callback, data);
}

void RC_CCONV pe2_ra_complete(rc_client_t* client, int media_lookup, uint32_t award, rc_client_server_callback_t callback, void* data, int status,
                              const char* body, size_t length)
{
    rc_api_server_response_t response;
    response.http_status_code = status ? status : (award ? RC_API_SERVER_RESPONSE_RETRYABLE_CLIENT_ERROR :
                                                          RC_API_SERVER_RESPONSE_CLIENT_ERROR);
    response.body = body;
    response.body_length = length;
    /* Casual rc_client tolerates arbitrary media. Keep tracking tied to
     * the same PlayStation game before announcing that tracking resumed. */
    if (media_lookup) {
        const rc_client_game_t* game = rc_client_get_game_info(client);
        rc_api_resolve_hash_response_t lookup;
        int parsed = rc_api_process_resolve_hash_server_response(&lookup, &response);
        int valid = parsed == RC_OK && lookup.response.succeeded && game &&
                    game->id && lookup.game_id == game->id && status == 200;
        rc_api_destroy_resolve_hash_response(&lookup);
        if (!valid) {
            response.http_status_code = RC_API_SERVER_RESPONSE_CLIENT_ERROR;
            response.body = "";
            response.body_length = 0;
        }
    }
    /* A trigger is local. Announce a saved award only when the server confirms
     * this request's ID. Leave rejection and retry handling to rc_client. */
    if (award && status == 200) {
        rc_api_award_achievement_response_t result;
        const int parsed = rc_api_process_award_achievement_server_response(&result, &response);
        if (parsed == RC_OK && result.response.succeeded) {
            const rc_client_achievement_t* item = rc_client_get_achievement_info(client, award);
            void* ctx = rc_client_get_userdata(client);
            if (result.response.error_message) {
                pe2_ra_event(ctx, DUPLICATE, NULL, NULL, 0, 0);
            } else if (item && result.awarded_achievement_id == award) {
                pe2_ra_event(ctx, AWARDED, item->title, item->description, item->points, item->id);
            } else {
                pe2_ra_event(ctx, UNSAVED, NULL, NULL, 0, 0);
            }
        }
        rc_api_destroy_award_achievement_response(&result);
    }
    callback(&response, data);
}

/* Never forward an API error string, which may contain server-echoed inputs. */
static void failed(rc_client_t* client, int result, const char* message)
{
    switch (result) {
        case RC_NO_RESPONSE: message = "RetroAchievements did not respond."; break;
        case RC_INVALID_CREDENTIALS: message = "RetroAchievements rejected the login."; break;
        case RC_EXPIRED_TOKEN: message = "RetroAchievements login expired. Sign in again."; break;
        case RC_LOGIN_REQUIRED: message = "Sign in to RetroAchievements first."; break;
        case RC_NO_GAME_LOADED: message = "No RetroAchievements game loaded for this disc."; break;
    }
    pe2_ra_event(rc_client_get_userdata(client), ERROR_EVENT, message, NULL, 0, 0);
}

static void RC_CCONV on_login(int result, const char* error, rc_client_t* client, void* data)
{
    const rc_client_user_t* user = rc_client_get_user_info(client);
    (void)error;
    (void)data;
    if (result != RC_OK || !user || !user->username || !*user->username || !user->token || !*user->token)
        failed(client, result, "RetroAchievements login failed.");
    else
        pe2_ra_event(rc_client_get_userdata(client), LOGIN, user->username, user->token, 0, 0);
}

static void RC_CCONV on_load(int result, const char* error, rc_client_t* client, void* data)
{
    const rc_client_game_t* game = rc_client_get_game_info(client);
    rc_client_user_game_summary_t summary;
    (void)error;
    (void)data;
    if (result != RC_OK || !game || !game->id || !game->title || game->console_id != RC_CONSOLE_PLAYSTATION) {
        failed(client, result, "Could not load RetroAchievements for this PlayStation disc.");
        return;
    }

    /* The session response includes prior Casual and Hardcore unlocks.
     * A player with the full set may have nothing left to evaluate. */
    rc_client_get_user_game_summary(client, &summary);
    if (!summary.num_core_achievements || rc_client_get_hardcore_enabled(client) ||
        rc_client_get_spectator_mode_enabled(client)) {
        failed(client, RC_API_FAILURE, "Could not start a Casual session for this game.");
        return;
    }
    pe2_ra_event(rc_client_get_userdata(client), LOADED, game->title, NULL,
                 summary.num_unlocked_achievements, summary.num_core_achievements);
}

static void RC_CCONV on_media(int result, const char* error, rc_client_t* client, void* data)
{
    (void)error;
    (void)data;
    if (result != RC_OK)
        failed(client, result, "RetroAchievements disc change failed.");
    else
        pe2_ra_event(rc_client_get_userdata(client), MEDIA_CHANGED, NULL, NULL, 0, 0);
}

static void RC_CCONV on_event(const rc_client_event_t* event, rc_client_t* client)
{
    void* ctx = rc_client_get_userdata(client);
    if (event->type == RC_CLIENT_EVENT_ACHIEVEMENT_TRIGGERED && event->achievement) {
        if (event->achievement->id >= WARNING_ID)
            pe2_ra_event(ctx, NOTICE, event->achievement->title, NULL, 0, 0);
        else if (event->achievement->category == RC_CLIENT_ACHIEVEMENT_CATEGORY_CORE)
            pe2_ra_event(ctx, PENDING, event->achievement->badge_name, NULL, event->achievement->id, 0);
    } else if (event->type == RC_CLIENT_EVENT_SERVER_ERROR) {
        pe2_ra_event(ctx, UNSAVED, NULL, NULL, 0, 0);
    } else if (event->type == RC_CLIENT_EVENT_DISCONNECTED) {
        pe2_ra_event(ctx, RETRYING, NULL, NULL, 0, 0);
    } else if (event->type == RC_CLIENT_EVENT_RECONNECTED) {
        pe2_ra_event(ctx, SYNCED, NULL, NULL, 0, 0);
    }
}

rc_client_t* RC_CCONV pe2_ra_create(void)
{
    rc_client_t* client = rc_client_create(read_memory, request);
    if (client) {
        rc_client_set_hardcore_enabled(client, 0);
        rc_client_set_spectator_mode_enabled(client, 0);
        rc_client_set_event_handler(client, on_event);
    }
    return client;
}

void RC_CCONV pe2_ra_login(rc_client_t* client, const char* user, const char* secret, int is_token)
{
    if (is_token)
        rc_client_begin_login_with_token(client, user, secret, on_login, NULL);
    else
        rc_client_begin_login_with_password(client, user, secret, on_login, NULL);
}

void RC_CCONV pe2_ra_load(rc_client_t* client, const char* hash)
{
    rc_client_begin_load_game(client, hash, on_load, NULL);
}

void RC_CCONV pe2_ra_change_media(rc_client_t* client, const char* hash)
{
    rc_client_begin_change_media(client, hash, on_media, NULL);
}
