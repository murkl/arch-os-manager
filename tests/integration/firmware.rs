use super::*;

#[test]
fn firmware_with_nothing_to_update_is_no_failure() {
    let sandbox = Sandbox::new("firmware");
    sandbox.stand_in("fwupdmgr", "echo '{}'; exit 2");
    let none = sandbox.op("firmware list", &[]);
    assert_eq!(none.events, NONE);
    assert_eq!(
        none.calls,
        ["fwupdmgr get-updates --json --no-metadata-check --no-remote-check"]
    );
    assert_eq!((none.code, told(&none.out)), (Some(0), vec![json!([])]));
    sandbox.stand_in("fwupdmgr", "exit 2");
    let silent = sandbox.op("firmware list", &[]);
    assert_eq!((silent.code, told(&silent.out)), (Some(0), vec![json!([])]));
    // A device is listed with its first release, one without a release is not.
    let devices = r#"{"Devices":[
        {"Name":"UEFI","Version":"1.0","Releases":[
            {"Version":"1.2","Summary":"Fixes"},{"Version":"1.1","Summary":"Older"}]},
        {"Name":"SSD","Version":"3"}]}"#;
    sandbox.stand_in("fwupdmgr", &format!("echo '{devices}'"));
    let listed = sandbox.op("firmware list", &[]);
    let update = json!({"device": "UEFI", "current": "1.0", "new": "1.2", "summary": "Fixes"});
    assert_eq!(
        (listed.code, told(&listed.out)),
        (Some(0), vec![json!([update])])
    );
    assert_eq!(listed.events, NONE);
    sandbox.stand_in("fwupdmgr", "echo 'no json'");
    let unread = sandbox.op("firmware list", &[]);
    assert_eq!((unread.code, &*unread.out), (Some(1), ""));
    assert_eq!(unread.events, ["fail\t1"]);
    assert!(unread.err.starts_with("fwupdmgr: "), "{}", unread.err);
    sandbox.stand_in("fwupdmgr", "exit 1");
    let unlisted = sandbox.op("firmware list", &[]);
    assert_eq!((unlisted.code, &*unlisted.out), (Some(1), ""));
    assert_eq!(
        unlisted.calls,
        ["fwupdmgr get-updates --json --no-metadata-check --no-remote-check"]
    );
    assert_eq!(unlisted.events, ["fail\t1"]);

    sandbox.stand_in("sudo", r#"if [ "$2" = update ]; then exit 2; fi"#);
    let quiet = sandbox.op("firmware update", RUN);
    assert_eq!(quiet.out, "");
    assert_eq!(
        quiet.calls,
        [
            "systemd-inhibit --list",
            "sudo fwupdmgr refresh --force",
            "sudo fwupdmgr update --assume-yes --no-reboot-check --no-unreported-check"
        ]
    );
    assert_eq!(quiet.code, Some(0));
    let update = "sudo fwupdmgr update --assume-yes --no-reboot-check --no-unreported-check";
    assert_eq!(
        quiet.events,
        [
            "step\trefresh",
            "cmd\tsudo fwupdmgr refresh --force",
            "step\tupdate",
            &format!("cmd\t{update}"),
        ]
    );
    let asking = sandbox.op("firmware update", &[("terminal", "on")]);
    assert_eq!((asking.code, &*asking.out), (Some(0), ""));
    assert_eq!(asking.events, ["step\trefresh", "step\tupdate"]);
    assert_eq!(
        asking.calls,
        [
            "sudo fwupdmgr refresh --force",
            "sudo fwupdmgr update --no-reboot-check --no-unreported-check"
        ]
    );
    assert_eq!(
        asking.calls[1],
        "sudo fwupdmgr update --no-reboot-check --no-unreported-check"
    );

    sandbox.stand_in("sudo", "exit 1");
    let refused = sandbox.op("firmware update", &[]);
    assert_eq!(refused.out, "");
    assert_eq!(refused.events, ["step\trefresh"]);
    assert_eq!(refused.calls, ["sudo fwupdmgr refresh --force"]);
    assert_eq!(refused.code, Some(10));
}
