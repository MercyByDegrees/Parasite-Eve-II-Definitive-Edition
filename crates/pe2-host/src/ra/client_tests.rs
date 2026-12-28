//! Drive the actual pinned rc_client with an in-process transport. No sockets.
use super::*;

unsafe extern "C" {
    fn rc_client_get_hardcore_enabled(client: Native) -> c_int;
    fn rc_client_get_spectator_mode_enabled(client: Native) -> c_int;
}

const DISC: &str = "11111111111111111111111111111111";
const OTHER: &str = "22222222222222222222222222222222";
const GAME: &str = r#"{
    "Success":true,"GameId":17,"Title":"Fixture","ConsoleId":12,
    "ImageIconUrl":"https://example.invalid/Images/1.png","RichPresenceGameId":17,
    "RichPresencePatch":"","Sets":[{
        "AchievementSetId":1,"GameId":17,"Title":null,"Type":"core",
        "ImageIconUrl":"https://example.invalid/Images/1.png",
        "Achievements":[{
            "ID":101,"Title":"Scratch","Description":"Fixture","Flags":3,"Points":5,
            "MemAddr":"0xH000001=3_0xH2003ff=7","Author":"Fixture","BadgeName":"00001",
            "Created":1367266583,"Modified":1376929305
        }],"Leaderboards":[{
            "ID":202,"Title":"Inactive","Description":"Fixture","Format":"SCORE",
            "Mem":"STA:0xH000001=3::CAN:0xH000002=1::SUB:0xH2003ff=7::VAL:0x 0003"
        }]
    }]
}"#;

fn respond(requests: &Receiver<Request>, expected: &str, body: &str) {
    let request = requests.try_recv().expect("expected a pending request");
    assert!(request.form == expected.as_bytes());
    let response = Response { status: 200, body: CString::new(body).unwrap() };
    assert!(request.reply.send(Some(response)).is_ok());
}

fn logged_in() -> (Client, Receiver<Request>) {
    let (mut client, requests, _) = Client::init().unwrap();
    client.login("tester", "pass", false);
    assert!(client.tick(None).is_empty());
    respond(&requests, "r=login2&u=tester&p=pass", r#"{"Success":true,"User":"Tester","Token":"abc"}"#);
    assert!(matches!(client.tick(None).as_slice(), [Event::Login(user, token)] if user == "Tester" && token == "abc"));
    (client, requests)
}

const FRESH: &str = r#"{"Success":true,"Unlocks":[],"HardcoreUnlocks":[]}"#;
const SAVED: &str = r#"{"Success":true,"AchievementID":101,"Score":0,"SoftcoreScore":5,"AchievementsRemaining":0}"#;

fn session(client: &mut Client, requests: &Receiver<Request>, hash: &str, token: &str, response: &str) {
    assert!(client.tick(None).is_empty());
    respond(requests, &format!("r=startsession&u=Tester&t={token}&g=17&h=0&m={hash}&l=12.5"), response);
}

fn assert_casual(client: &Client) {
    unsafe {
        assert_eq!(rc_client_get_hardcore_enabled(client.native.as_ptr()), 0);
        assert_eq!(rc_client_get_spectator_mode_enabled(client.native.as_ptr()), 0);
    }
}

fn start(game: &str, response: &str) -> (Client, Receiver<Request>) {
    let (mut client, requests) = logged_in();
    assert_casual(&client);
    client.load(DISC);
    respond(&requests, &format!("r=achievementsets&u=Tester&t=abc&m={DISC}"), game);
    session(&mut client, &requests, DISC, "abc", response);
    (client, requests)
}

fn trigger(client: &mut Client) -> Vec<Event> {
    let mut ram = vec![0; RAM_SIZE];
    assert!(client.tick(Some(&ram)).is_empty());
    ram[1] = 3;
    ram[RAM_SIZE - 1] = 7;
    assert!(client.tick(None).is_empty());
    let events = client.tick(Some(&ram));
    assert!(client.tick(Some(&ram)).is_empty());
    events
}

fn answer_award(requests: &Receiver<Request>, body: Option<&str>) {
    let request = requests.try_recv().expect("expected a Casual award");
    assert!(request.form.starts_with(format!("r=awardachievement&u=Tester&t=abc&a=101&h=0&m={DISC}&").as_bytes()));
    assert_eq!(operation(ENDPOINT.as_bytes(), FORM.as_bytes(), &request.form), Some(Operation::Award(101)));
    let reply = body.map(|s| Response { status: 200, body: CString::new(s).unwrap() });
    assert!(request.reply.send(reply).is_ok());
}

#[test]
fn casual_waits_for_award_confirmation_and_supports_disc_change() {
    let (mut client, requests) = start(GAME, FRESH);
    assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(title, 0, 1)] if title == "Fixture"));
    assert_casual(&client);
    assert!(matches!(trigger(&mut client).as_slice(), [Event::Pending(101, badge)] if badge == "00001"));
    answer_award(&requests, Some(SAVED));
    assert!(
        matches!(client.tick(None).as_slice(), [Event::Awarded(name, detail, 5, 101)] if name == "Scratch" && detail == "Fixture")
    );
    assert!(trigger(&mut client).is_empty());
    assert!(client.state.pending.is_empty());
    assert!(requests.try_recv().is_err());

    client.change_media(OTHER);
    respond(&requests, &format!("r=gameid&m={OTHER}"), r#"{"Success":true,"GameID":17}"#);
    assert!(matches!(client.tick(None).as_slice(), [Event::MediaChanged]));
    client.change_media(DISC); // cached hash is resolved synchronously
    assert!(matches!(client.tick(None).as_slice(), [Event::MediaChanged]));
    assert_casual(&client);
    assert!(requests.try_recv().is_err());
}

#[test]
fn partial_and_complete_accounts_skip_existing_unlocks() {
    let entry = GAME.split_once("\"Achievements\":[").unwrap().1.split_once("],\"Leaderboards\"").unwrap().0;
    let next = entry.replace("\"ID\":101", "\"ID\":102").replace("000001=3", "000001=4");
    let two = GAME.replace(entry, &format!("{entry},{next}"));
    for (hardcore, expected) in [("", 1), (r#"{"ID":102,"When":1234567890}"#, 2)] {
        let history =
            format!(r#"{{"Success":true,"Unlocks":[{{"ID":101,"When":1234567890}}],"HardcoreUnlocks":[{hardcore}]}}"#);
        let (mut client, requests) = start(&two, &history);
        assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(_, count, 2)] if *count == expected));
        assert!(trigger(&mut client).is_empty());
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn warning_is_a_notice_and_never_an_award() {
    let entry = GAME.split_once("\"Achievements\":[").unwrap().1.split_once("],\"Leaderboards\"").unwrap().0;
    let other = entry.replace("\"ID\":101", "\"ID\":102").replace("000001=3", "000001=4");
    let notice = entry.replace("\"ID\":101", "\"ID\":101000001").replace("Scratch", "Unknown Emulator");
    let (mut client, requests) = start(&GAME.replace(entry, &format!("{other},{notice}")), FRESH);
    assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(_, 0, 1)]));
    assert!(matches!(trigger(&mut client).as_slice(), [Event::Notice(text)] if text == "Unknown Emulator"));
    assert!(requests.try_recv().is_err());
}

#[test]
fn failed_awards_do_not_announce_success_and_lost_replies_retry() {
    for failure in [
        Some(r#"{"Success":false,"Error":"Denied"}"#),
        Some(r#"{"Success":true,"AchievementID":102,"Score":0,"SoftcoreScore":5}"#),
        None,
    ] {
        let (mut client, requests) = start(GAME, FRESH);
        assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(..)]));
        assert!(matches!(trigger(&mut client).as_slice(), [Event::Pending(101, badge)] if badge == "00001"));
        answer_award(&requests, failure);
        let events = client.tick(None);
        if failure.is_none() {
            assert!(!events.iter().any(|e| matches!(e, Event::Awarded(..))));
            answer_award(&requests, Some(SAVED));
            assert!(matches!(client.tick(None).as_slice(), [Event::Awarded(..)]));
        } else {
            assert!(matches!(events.as_slice(), [Event::Unsaved]));
        }
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn rejected_session_does_not_start_tracking() {
    let (mut client, requests) = start(GAME, r#"{"Success":false,"Error":"No session"}"#);
    assert!(matches!(client.tick(None).as_slice(), [Event::Error(_)]));
    assert!(trigger(&mut client).is_empty());
    assert!(requests.try_recv().is_err());
}

#[test]
fn duplicate_confirmation_never_replays_a_popup() {
    let (mut client, requests) = start(GAME, FRESH);
    assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(..)]));
    assert!(matches!(trigger(&mut client).as_slice(), [Event::Pending(101, badge)] if badge == "00001"));
    answer_award(
        &requests,
        Some(r#"{"Success":false,"Error":"User already has this achievement awarded.","AchievementID":101}"#),
    );
    assert!(matches!(client.tick(None).as_slice(), [Event::Duplicate]));
    assert!(requests.try_recv().is_err());
}

#[test]
fn close_after_final_award_before_the_next_frame() {
    let (mut client, requests) = start(GAME, FRESH);
    assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(..)]));
    assert!(matches!(trigger(&mut client).as_slice(), [Event::Pending(101, badge)] if badge == "00001"));
    answer_award(&requests, Some(SAVED));
    assert!(matches!(client.tick(None).as_slice(), [Event::Awarded(..)]));
    drop(client);
    assert!(requests.try_recv().is_err());
}

#[test]
fn media_must_belong_to_the_active_game() {
    for id in [0, 18] {
        let (mut client, requests) = start(GAME, FRESH);
        assert!(matches!(client.tick(None).as_slice(), [Event::Loaded(_, _, 1)]));
        client.change_media(OTHER);
        respond(&requests, &format!("r=gameid&m={OTHER}"), &format!(r#"{{"Success":true,"GameID":{id}}}"#));
        assert!(matches!(client.tick(None).as_slice(), [Event::Error(_)]));
    }
}

#[test]
fn token_login_and_queued_load_pump_only_on_tick() {
    let (mut client, requests, _) = Client::init().unwrap();
    client.login("tester", "previous", true);
    client.load(DISC);
    respond(&requests, "r=login2&u=tester&t=previous", r#"{"Success":true,"User":"Tester","Token":"new"}"#);
    assert!(requests.try_recv().is_err());
    assert!(matches!(client.tick(None).as_slice(), [Event::Login(user, token)] if user == "Tester" && token == "new"));
    respond(&requests, &format!("r=achievementsets&u=Tester&t=new&m={DISC}"), GAME);
    session(&mut client, &requests, DISC, "new", FRESH);
    let ram = vec![0; RAM_SIZE];
    assert!(matches!(client.tick(Some(&ram)).as_slice(), [Event::Loaded(_, 0, 1)]));
    client.change_media(OTHER);
    let request = requests.try_recv().unwrap();
    drop(client);
    assert!(request.reply.send(None).is_err());
}

#[test]
fn invalid_inputs_and_server_echoes_are_private() {
    let (mut client, requests, _) = Client::init().unwrap();
    client.login("tester", "private\0input", false);
    client.load("[NO HASH]");
    client.change_media("not a hash");
    assert!(matches!(client.tick(None).as_slice(), [Event::Error(_), Event::Error(_), Event::Error(_)]));
    assert!(requests.try_recv().is_err());
    client.login("tester", "private", true);
    respond(&requests, "r=login2&u=tester&t=private", r#"{"Success":false,"Error":"echo private"}"#);
    assert!(matches!(client.tick(None).as_slice(), [Event::Error(message)] if !message.contains("private")));
}

#[test]
fn bad_disc_and_late_completion() {
    let (mut client, requests) = logged_in();
    client.load(DISC);
    respond(
        &requests,
        &format!("r=achievementsets&u=Tester&t=abc&m={DISC}"),
        r#"{"Success":false,"Code":"not_found"}"#,
    );
    assert!(matches!(client.tick(None).as_slice(), [Event::Error(_)]));
    client.load(OTHER);
    let request = requests.try_recv().unwrap();
    drop(client);
    assert!(request.reply.send(None).is_err());
}

#[test]
fn dropping_login_and_losing_worker_are_safe() {
    let (mut client, requests, _) = Client::init().unwrap();
    client.login("tester", "pass", false);
    let request = requests.try_recv().unwrap();
    drop(client);
    assert!(request.reply.send(None).is_err());
    let (mut client, requests, _) = Client::init().unwrap();
    drop(requests);
    client.login("tester", "pass", false);
    assert!(matches!(client.tick(None).as_slice(), [Event::Error(_)]));
    assert!(client.tick(None).is_empty());
}

#[test]
fn snapshot_and_memory_bounds() {
    let (mut client, _, _) = Client::init().unwrap();
    let mut ram = vec![0; RAM_SIZE + 1];
    ram[RAM_SIZE - 1] = 123;
    for bad in [&ram[..RAM_SIZE - 1], &ram[..]] {
        assert!(matches!(client.tick(Some(bad)).as_slice(), [Event::Error(_)]));
    }
    let mut ctx = Context { state: &mut client.state, ram: Some(&ram[..RAM_SIZE]) };
    let mut dest = [0; 4];
    let len = RAM_SIZE as u32;
    for (address, count) in [(len, 1), (len - 1, 2), (u32::MAX, 4), (1, u32::MAX)] {
        assert_eq!(unsafe { pe2_ra_read(ptr::from_mut(&mut ctx).cast(), address, dest.as_mut_ptr(), count) }, 0);
        assert_eq!(dest, [0; 4]);
    }
    assert_eq!(unsafe { pe2_ra_read(ptr::from_mut(&mut ctx).cast(), len - 1, dest.as_mut_ptr(), 1) }, 1);
    assert_eq!(dest, [123, 0, 0, 0]);
}

#[test]
fn transport_only_accepts_casual_and_never_leaderboards() {
    let (client, _, ua) = Client::init().unwrap();
    assert_casual(&client);
    assert_eq!(ua, format!("PE2DE/{} (Windows) rcheevos/12.5", crate::launcher_update::VERSION));
    let agent = https_agent(ua);
    assert!(agent.config().https_only());
    assert_eq!(agent.config().max_redirects(), 0);
    assert!(agent.config().proxy().is_none());
    let check = |form: &str| operation(ENDPOINT.as_bytes(), FORM.as_bytes(), form.as_bytes());
    for form in [
        "r=startsession",
        "r=ping",
        "r=awardachievement",
        "r=submitlbentry",
        "r=login2&r=awardachievement",
        &format!("r=startsession&u=Tester&t=abc&g=17&h=1&m={DISC}&l=12.5"),
        &format!("r=ping&u=Tester&t=abc&g=17&h=1&x={DISC}"),
        &format!("r=awardachievement&u=Tester&t=abc&a=101&h=1&m={DISC}&v={OTHER}"),
        &format!("r=awardachievement&u=Tester&t=abc&a=101&m={DISC}&v={OTHER}"),
        &format!("r=awardachievement&u=Tester&t=abc&a=101&h=0&h=1&m={DISC}&v={OTHER}"),
        &format!("r=awardachievement&u=Tester&t=abc&a=101000001&h=0&m={DISC}&v={OTHER}"),
    ] {
        assert!(check(form).is_none());
    }
    assert_eq!(check(&format!("r=ping&u=Tester&t=abc&g=17&h=0&x={DISC}")), Some(Operation::Ping));
    assert_eq!(check(&format!("r=ping&u=Tester&t=abc&g=17&m=The+Motel&h=0&x={DISC}")), Some(Operation::Ping));
    assert_eq!(
        check(&format!("r=awardachievement&u=Tester&t=abc&a=101&h=0&m={DISC}&o=9&v={OTHER}")),
        Some(Operation::Award(101))
    );
    for url in [
        "http://retroachievements.org/dorequest.php",
        "https://example.invalid/dorequest.php",
        "https://retroachievements.org/dorequest.php?x",
    ] {
        assert!(operation(url.as_bytes(), FORM.as_bytes(), b"r=login2&u=tester&p=pass").is_none());
    }
}

// Run alone. Use the actual boot loader, guest memory, both local optical
// images and native client, but keep all transport in memory.
#[test]
#[ignore = "requires a private PE2_HOME with both original US discs"]
fn local_playstation_capture() {
    use crate::ra::{self, ACTIVE, FRAMES, Frames};
    let discs = &crate::config::get().discs;
    let first = discs.disc1.as_ref().unwrap();
    let second = discs.disc2.as_ref().unwrap();
    let hash1 = ra::hash::identify(first).unwrap();
    let hash2 = ra::hash::identify(second).unwrap();
    assert_eq!(hash1, "813cc94b6570b8072746d762e27d4899");
    assert_eq!(hash2, "82a4a22c0a6cfd14f38e77410d0a12d2");
    let mut disc = crate::disc::open(first).unwrap();
    let (_, exe) = crate::disc::iso9660::boot_executable(disc.as_mut()).unwrap();
    assert_eq!(unsafe { crate::ffi::pc_boot_load(exe.as_ptr(), exe.len()) }, 0);
    let pool = FRAMES.get_or_init(Frames::new);
    let mut out = vec![0; RAM_SIZE].into_boxed_slice();
    let (mut client, requests) = logged_in();
    client.load(&hash1);
    respond(&requests, &format!("r=achievementsets&u=Tester&t=abc&m={hash1}"), GAME);
    session(&mut client, &requests, &hash1, "abc", FRESH);
    let mut earned = 0;
    assert_eq!(ra::wait_for_set(&mut client, false, &mut earned).unwrap(), Some(("Fixture".to_string(), 1)));
    ACTIVE.store(true, Ordering::Release);
    for _ in 0..60 {
        ra::vblank();
        assert!(pool.take(&mut out));
        assert!(client.tick(Some(&out)).is_empty());
    }
    ACTIVE.store(false, Ordering::Release);
    let a = u32::from_le_bytes(exe[24..28].try_into().unwrap()) as usize - 0x8000_0000;
    // Boot installs native jumps in the code segment. Compare the copy to
    // the entire actual post-boot mapping, including those jumps, instead
    // of comparing executable code bytes to an unmodified disc image.
    let mapped = unsafe { std::slice::from_raw_parts(0x8000_0000usize as *const u8, ra::RAM) };
    let scratch = unsafe { std::slice::from_raw_parts(0x1f80_0000usize as *const u8, ra::SCRATCH) };
    assert!(out[..ra::RAM] == *mapped);
    assert!(out[ra::RAM..] == *scratch);
    assert!(out[a..a + 1024].iter().any(|&b| b != 0));
    assert!(out[a..a + 1024].iter().zip(&exe[2048..3072]).filter(|(x, y)| x == y).count() > 768);
    client.change_media(&hash2);
    respond(&requests, &format!("r=gameid&m={hash2}"), r#"{"Success":true,"GameID":17}"#);
    assert_eq!(ra::wait_for_set(&mut client, true, &mut earned).unwrap(), None);
    assert_casual(&client);
    assert!(requests.try_recv().is_err());
}
