use super::*;

/// What `packages versions` answers, from a line for each version, with `cache` or `archive`
/// and where it lies between tabs, and the line `failed`, a tab and `archive` where the archive
/// was out of reach.
fn versions(lines: &str) -> Vec<Value> {
    let (mut versions, mut unreachable) = (Vec::new(), false);
    for line in lines.lines() {
        match line.split('\t').collect::<Vec<_>>()[..] {
            ["failed", "archive"] => unreachable = true,
            [version, place @ ("cache" | "archive"), location] => versions.push(json!({
                "version": version,
                "location": location,
                "cached": place == "cache",
            })),
            _ => panic!("{line}"),
        }
    }
    vec![json!({"versions": versions, "unreachable": unreachable})]
}

#[test]
fn the_installed_packages_come_as_three_lists() {
    let sandbox = Sandbox::new("packages-installed");
    let lists = |all: &str, explicit: &str, foreign: &str| {
        let answers = r#"case "$1" in
            -Q) ALL ;;
            -Qqe) EXPLICIT ;;
            -Qqm) FOREIGN ;;
        esac"#;
        let answers = answers.replace("ALL", all).replace("EXPLICIT", explicit);
        sandbox.stand_in("pacman", &answers.replace("FOREIGN", foreign));
        sandbox.op_at_once("packages installed", &[])
    };
    // By name, whatever the order pacman lists them in.
    let all = r"printf '%s\n' 'b 2:1.0-3' 'a 1.0-1' 'c d e'";
    let packages = |explicit: &str, foreign: &[&str]| {
        let package = |name: &str, version: &str| {
            json!({
                "name": name,
                "version": version,
                "explicit": name == explicit,
                "foreign": foreign.contains(&name),
            })
        };
        vec![json!([
            package("a", "1.0-1"),
            package("b", "2:1.0-3"),
            package("c", "d e"),
        ])]
    };
    let listed = lists(all, "echo a", "echo b; echo c");
    assert_eq!((listed.code, &*listed.err), (Some(0), ""));
    assert_eq!(told(&listed.out), packages("a", &["b", "c"]));
    assert_eq!(listed.calls, ["pacman -Q", "pacman -Qqe", "pacman -Qqm"]);
    assert_eq!(listed.events, NONE);

    // pacman ends with 1 when a list is empty.
    let alone = lists(all, "exit 1", "exit 1");
    assert_eq!((alone.code, told(&alone.out)), (Some(0), packages("", &[])));
    assert_eq!(
        (&alone.calls, &alone.events),
        (&listed.calls, &listed.events)
    );
    let none = lists("true", "exit 1", "exit 1");
    assert_eq!((none.code, told(&none.out)), (Some(0), vec![json!([])]));
    assert_eq!((&none.calls, &none.events), (&listed.calls, &listed.events));

    let failed = lists("echo 'a 1-1'; exit 3", "echo a", "echo b");
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.events, ["fail\t3"]);
    assert_eq!(failed.calls, ["pacman -Q", "pacman -Qqm"]);

    let failed = lists(all, "echo a; exit 2", "echo b");
    assert_eq!(failed.out, "");
    assert_eq!(failed.events, ["fail\t2"]);
    assert_eq!((failed.code, &failed.calls), (Some(1), &listed.calls));

    let failed = lists(all, "echo a", "echo b; exit 4");
    assert_eq!(failed.out, "");
    assert_eq!(failed.events, ["fail\t4"]);
    assert_eq!((failed.code, &failed.calls), (Some(1), &listed.calls));
}

#[test]
fn a_search_that_finds_nothing_is_no_failure() {
    let sandbox = Sandbox::new("packages-search");
    let matches = "echo 'core/foo 1.0-1'; echo '    Foo'; echo '    for all'
        echo 'extra/bar 2:3-4 (group) [installed: 2:3-3]'; echo '    Bar'";
    sandbox.stand_in("pacman", matches);
    let found = sandbox.op_of("packages search", &["^fo+ bar$"], TRACED);
    assert_eq!(sandbox.tree(), []);
    let package = |repo: &str, name: &str, version: &str, description: &str| {
        json!({
            "repo": repo,
            "name": name,
            "version": version,
            "description": description,
            "installed": name == "bar",
        })
    };
    let listed = json!([
        package("core", "foo", "1.0-1", "Foo for all"),
        package("extra", "bar", "2:3-4", "Bar"),
    ]);
    assert_eq!((found.code, told(&found.out)), (Some(0), vec![listed]));
    assert_eq!(found.calls, ["pacman -Ss -- ^fo+ bar$"]);
    assert_eq!(found.events, ["cmd\tpacman -Ss -- '^fo+ bar$'"]);

    sandbox.stand_in("pacman", "exit 1");
    let nothing = sandbox.op("packages search foo", &[]);
    assert_eq!(nothing.events, NONE);
    assert_eq!(nothing.calls, ["pacman -Ss -- foo"]);
    assert_eq!(
        (nothing.code, told(&nothing.out), nothing.events.len()),
        (Some(0), vec![json!([])], 0)
    );
    sandbox.stand_in("pacman", "exit 2");
    let failed = sandbox.op("packages search foo", &[]);
    assert_eq!(failed.out, "");
    assert_eq!(failed.calls, ["pacman -Ss -- foo"]);
    assert_eq!(
        (failed.code, &failed.events[..]),
        (Some(1), &["fail\t2".to_string()][..])
    );

    let unasked = sandbox.op("packages search", &[]);
    assert_eq!((unasked.code, &*unasked.out), (Some(1), ""));
    assert_eq!(unasked.calls, NONE);
    assert_eq!(
        (unasked.calls.len(), &unasked.events[..]),
        (0, &["fail\t1".to_string()][..])
    );
}

#[test]
fn the_aur_is_asked_a_hundred_names_at_a_time() {
    let sandbox = Sandbox::new("packages-aur");
    let rpc = "https://aur.archlinux.org/rpc/";
    // An answer with one package, named after the last field of the request.
    let answers = r#"asked="${@: -2:1}"
        printf '{"type":"multiinfo","results":[{"Name":"%s","PackageBase":"base","Version":"1-1"}]}' "${asked#*=}""#;
    sandbox.stand_in("curl", answers);
    let package = |name: &str| {
        json!({
            "name": name,
            "package_base": "base",
            "version": "1-1",
            "description": null,
            "url": null,
            "num_votes": 0,
            "popularity": 0.0,
            "out_of_date": null,
            "maintainer": null,
            "last_modified": 0,
            "depends": null,
            "make_depends": null,
            "check_depends": null,
        })
    };
    let found = sandbox.op_of("packages aur-search", &["foo bar"], TRACED);
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (found.code, told(&found.out)),
        (Some(0), vec![json!([package("foo bar")])])
    );
    let search = "-G --data-urlencode v=5 --data-urlencode type=search \
                  --data-urlencode by=name-desc --data-urlencode";
    assert_eq!(found.calls, [format!("{FETCH} {search} arg=foo bar {rpc}")]);
    assert_eq!(
        found.events,
        [format!("cmd\t{FETCH} {search} 'arg=foo bar' {rpc}")]
    );

    let names: Vec<String> = (0..201).map(|n| format!("p{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let asked = sandbox.op_of("packages aur-info", &names, &[]);
    assert_eq!(asked.events, NONE);
    assert_eq!(
        asked.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p0 --data-urlencode arg[]=p1 --data-urlencode arg[]=p2 --data-urlencode arg[]=p3 --data-urlencode arg[]=p4 --data-urlencode arg[]=p5 --data-urlencode arg[]=p6 --data-urlencode arg[]=p7 --data-urlencode arg[]=p8 --data-urlencode arg[]=p9 --data-urlencode arg[]=p10 --data-urlencode arg[]=p11 --data-urlencode arg[]=p12 --data-urlencode arg[]=p13 --data-urlencode arg[]=p14 --data-urlencode arg[]=p15 --data-urlencode arg[]=p16 --data-urlencode arg[]=p17 --data-urlencode arg[]=p18 --data-urlencode arg[]=p19 --data-urlencode arg[]=p20 --data-urlencode arg[]=p21 --data-urlencode arg[]=p22 --data-urlencode arg[]=p23 --data-urlencode arg[]=p24 --data-urlencode arg[]=p25 --data-urlencode arg[]=p26 --data-urlencode arg[]=p27 --data-urlencode arg[]=p28 --data-urlencode arg[]=p29 --data-urlencode arg[]=p30 --data-urlencode arg[]=p31 --data-urlencode arg[]=p32 --data-urlencode arg[]=p33 --data-urlencode arg[]=p34 --data-urlencode arg[]=p35 --data-urlencode arg[]=p36 --data-urlencode arg[]=p37 --data-urlencode arg[]=p38 --data-urlencode arg[]=p39 --data-urlencode arg[]=p40 --data-urlencode arg[]=p41 --data-urlencode arg[]=p42 --data-urlencode arg[]=p43 --data-urlencode arg[]=p44 --data-urlencode arg[]=p45 --data-urlencode arg[]=p46 --data-urlencode arg[]=p47 --data-urlencode arg[]=p48 --data-urlencode arg[]=p49 --data-urlencode arg[]=p50 --data-urlencode arg[]=p51 --data-urlencode arg[]=p52 --data-urlencode arg[]=p53 --data-urlencode arg[]=p54 --data-urlencode arg[]=p55 --data-urlencode arg[]=p56 --data-urlencode arg[]=p57 --data-urlencode arg[]=p58 --data-urlencode arg[]=p59 --data-urlencode arg[]=p60 --data-urlencode arg[]=p61 --data-urlencode arg[]=p62 --data-urlencode arg[]=p63 --data-urlencode arg[]=p64 --data-urlencode arg[]=p65 --data-urlencode arg[]=p66 --data-urlencode arg[]=p67 --data-urlencode arg[]=p68 --data-urlencode arg[]=p69 --data-urlencode arg[]=p70 --data-urlencode arg[]=p71 --data-urlencode arg[]=p72 --data-urlencode arg[]=p73 --data-urlencode arg[]=p74 --data-urlencode arg[]=p75 --data-urlencode arg[]=p76 --data-urlencode arg[]=p77 --data-urlencode arg[]=p78 --data-urlencode arg[]=p79 --data-urlencode arg[]=p80 --data-urlencode arg[]=p81 --data-urlencode arg[]=p82 --data-urlencode arg[]=p83 --data-urlencode arg[]=p84 --data-urlencode arg[]=p85 --data-urlencode arg[]=p86 --data-urlencode arg[]=p87 --data-urlencode arg[]=p88 --data-urlencode arg[]=p89 --data-urlencode arg[]=p90 --data-urlencode arg[]=p91 --data-urlencode arg[]=p92 --data-urlencode arg[]=p93 --data-urlencode arg[]=p94 --data-urlencode arg[]=p95 --data-urlencode arg[]=p96 --data-urlencode arg[]=p97 --data-urlencode arg[]=p98 --data-urlencode arg[]=p99 https://aur.archlinux.org/rpc/",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p100 --data-urlencode arg[]=p101 --data-urlencode arg[]=p102 --data-urlencode arg[]=p103 --data-urlencode arg[]=p104 --data-urlencode arg[]=p105 --data-urlencode arg[]=p106 --data-urlencode arg[]=p107 --data-urlencode arg[]=p108 --data-urlencode arg[]=p109 --data-urlencode arg[]=p110 --data-urlencode arg[]=p111 --data-urlencode arg[]=p112 --data-urlencode arg[]=p113 --data-urlencode arg[]=p114 --data-urlencode arg[]=p115 --data-urlencode arg[]=p116 --data-urlencode arg[]=p117 --data-urlencode arg[]=p118 --data-urlencode arg[]=p119 --data-urlencode arg[]=p120 --data-urlencode arg[]=p121 --data-urlencode arg[]=p122 --data-urlencode arg[]=p123 --data-urlencode arg[]=p124 --data-urlencode arg[]=p125 --data-urlencode arg[]=p126 --data-urlencode arg[]=p127 --data-urlencode arg[]=p128 --data-urlencode arg[]=p129 --data-urlencode arg[]=p130 --data-urlencode arg[]=p131 --data-urlencode arg[]=p132 --data-urlencode arg[]=p133 --data-urlencode arg[]=p134 --data-urlencode arg[]=p135 --data-urlencode arg[]=p136 --data-urlencode arg[]=p137 --data-urlencode arg[]=p138 --data-urlencode arg[]=p139 --data-urlencode arg[]=p140 --data-urlencode arg[]=p141 --data-urlencode arg[]=p142 --data-urlencode arg[]=p143 --data-urlencode arg[]=p144 --data-urlencode arg[]=p145 --data-urlencode arg[]=p146 --data-urlencode arg[]=p147 --data-urlencode arg[]=p148 --data-urlencode arg[]=p149 --data-urlencode arg[]=p150 --data-urlencode arg[]=p151 --data-urlencode arg[]=p152 --data-urlencode arg[]=p153 --data-urlencode arg[]=p154 --data-urlencode arg[]=p155 --data-urlencode arg[]=p156 --data-urlencode arg[]=p157 --data-urlencode arg[]=p158 --data-urlencode arg[]=p159 --data-urlencode arg[]=p160 --data-urlencode arg[]=p161 --data-urlencode arg[]=p162 --data-urlencode arg[]=p163 --data-urlencode arg[]=p164 --data-urlencode arg[]=p165 --data-urlencode arg[]=p166 --data-urlencode arg[]=p167 --data-urlencode arg[]=p168 --data-urlencode arg[]=p169 --data-urlencode arg[]=p170 --data-urlencode arg[]=p171 --data-urlencode arg[]=p172 --data-urlencode arg[]=p173 --data-urlencode arg[]=p174 --data-urlencode arg[]=p175 --data-urlencode arg[]=p176 --data-urlencode arg[]=p177 --data-urlencode arg[]=p178 --data-urlencode arg[]=p179 --data-urlencode arg[]=p180 --data-urlencode arg[]=p181 --data-urlencode arg[]=p182 --data-urlencode arg[]=p183 --data-urlencode arg[]=p184 --data-urlencode arg[]=p185 --data-urlencode arg[]=p186 --data-urlencode arg[]=p187 --data-urlencode arg[]=p188 --data-urlencode arg[]=p189 --data-urlencode arg[]=p190 --data-urlencode arg[]=p191 --data-urlencode arg[]=p192 --data-urlencode arg[]=p193 --data-urlencode arg[]=p194 --data-urlencode arg[]=p195 --data-urlencode arg[]=p196 --data-urlencode arg[]=p197 --data-urlencode arg[]=p198 --data-urlencode arg[]=p199 https://aur.archlinux.org/rpc/",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p200 https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    // The packages of every answer, in the order asked.
    let each = json!([package("p99"), package("p199"), package("p200")]);
    assert_eq!((asked.code, told(&asked.out)), (Some(0), vec![each]));
    let info = "-G --data-urlencode v=5 --data-urlencode type=info --data-urlencode";
    let names_in = |call: &String| call.matches(" --data-urlencode arg[]=").count();
    assert_eq!(
        asked.calls.iter().map(names_in).collect::<Vec<_>>(),
        [100, 100, 1]
    );
    assert!(
        asked.calls[0].starts_with(&format!(
            "{FETCH} {info} arg[]=p0 --data-urlencode arg[]=p1 "
        )),
        "{}",
        asked.calls[0]
    );
    assert!(
        asked.calls[1].ends_with(&format!(" --data-urlencode arg[]=p199 {rpc}")),
        "{}",
        asked.calls[1]
    );
    assert_eq!(asked.calls[2], format!("{FETCH} {info} arg[]=p200 {rpc}"));
    let one = sandbox.op_of("packages aur-info", &["a b"], TRACED);
    assert_eq!(
        (one.code, told(&one.out)),
        (Some(0), vec![json!([package("a b")])])
    );
    assert_eq!(
        one.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=a b https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        one.events,
        [format!("cmd\t{FETCH} {info} 'arg[]=a b' {rpc}")]
    );
    let nothing = sandbox.op("packages aur-info", &[]);
    assert_eq!(nothing.events, NONE);
    assert_eq!(nothing.calls, NONE);
    assert_eq!(
        (nothing.code, told(&nothing.out), nothing.calls.len()),
        (Some(0), vec![json!([])], 0)
    );

    // An answer that is an error, or none, fails with what it says.
    for (answer, says) in [
        (
            r#"{"type":"error","error":"Too many package results."}"#,
            "AUR: Too many package results.\n",
        ),
        ("<html>", "AUR: expected value at line 1 column 1\n"),
    ] {
        sandbox.stand_in("curl", &format!("printf '%s' '{answer}'"));
        let refused = sandbox.op("packages aur-search f", &[]);
        assert_eq!((refused.code, &*refused.out), (Some(1), ""), "{answer}");
        assert_eq!(refused.events, ["fail\t1"], "{answer}");
        assert_eq!(refused.err, says);
    }

    // A request that fails ends it, and the rest is not asked.
    let refused = r#"case "$*" in *'arg[]=p100 '*) echo offline >&2; exit 6 ;; esac; printf x"#;
    sandbox.stand_in("curl", refused);
    let broken = sandbox.op_of("packages aur-info", &names, &[]);
    assert_eq!(broken.events, NONE);
    assert_eq!(
        broken.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p0 --data-urlencode arg[]=p1 --data-urlencode arg[]=p2 --data-urlencode arg[]=p3 --data-urlencode arg[]=p4 --data-urlencode arg[]=p5 --data-urlencode arg[]=p6 --data-urlencode arg[]=p7 --data-urlencode arg[]=p8 --data-urlencode arg[]=p9 --data-urlencode arg[]=p10 --data-urlencode arg[]=p11 --data-urlencode arg[]=p12 --data-urlencode arg[]=p13 --data-urlencode arg[]=p14 --data-urlencode arg[]=p15 --data-urlencode arg[]=p16 --data-urlencode arg[]=p17 --data-urlencode arg[]=p18 --data-urlencode arg[]=p19 --data-urlencode arg[]=p20 --data-urlencode arg[]=p21 --data-urlencode arg[]=p22 --data-urlencode arg[]=p23 --data-urlencode arg[]=p24 --data-urlencode arg[]=p25 --data-urlencode arg[]=p26 --data-urlencode arg[]=p27 --data-urlencode arg[]=p28 --data-urlencode arg[]=p29 --data-urlencode arg[]=p30 --data-urlencode arg[]=p31 --data-urlencode arg[]=p32 --data-urlencode arg[]=p33 --data-urlencode arg[]=p34 --data-urlencode arg[]=p35 --data-urlencode arg[]=p36 --data-urlencode arg[]=p37 --data-urlencode arg[]=p38 --data-urlencode arg[]=p39 --data-urlencode arg[]=p40 --data-urlencode arg[]=p41 --data-urlencode arg[]=p42 --data-urlencode arg[]=p43 --data-urlencode arg[]=p44 --data-urlencode arg[]=p45 --data-urlencode arg[]=p46 --data-urlencode arg[]=p47 --data-urlencode arg[]=p48 --data-urlencode arg[]=p49 --data-urlencode arg[]=p50 --data-urlencode arg[]=p51 --data-urlencode arg[]=p52 --data-urlencode arg[]=p53 --data-urlencode arg[]=p54 --data-urlencode arg[]=p55 --data-urlencode arg[]=p56 --data-urlencode arg[]=p57 --data-urlencode arg[]=p58 --data-urlencode arg[]=p59 --data-urlencode arg[]=p60 --data-urlencode arg[]=p61 --data-urlencode arg[]=p62 --data-urlencode arg[]=p63 --data-urlencode arg[]=p64 --data-urlencode arg[]=p65 --data-urlencode arg[]=p66 --data-urlencode arg[]=p67 --data-urlencode arg[]=p68 --data-urlencode arg[]=p69 --data-urlencode arg[]=p70 --data-urlencode arg[]=p71 --data-urlencode arg[]=p72 --data-urlencode arg[]=p73 --data-urlencode arg[]=p74 --data-urlencode arg[]=p75 --data-urlencode arg[]=p76 --data-urlencode arg[]=p77 --data-urlencode arg[]=p78 --data-urlencode arg[]=p79 --data-urlencode arg[]=p80 --data-urlencode arg[]=p81 --data-urlencode arg[]=p82 --data-urlencode arg[]=p83 --data-urlencode arg[]=p84 --data-urlencode arg[]=p85 --data-urlencode arg[]=p86 --data-urlencode arg[]=p87 --data-urlencode arg[]=p88 --data-urlencode arg[]=p89 --data-urlencode arg[]=p90 --data-urlencode arg[]=p91 --data-urlencode arg[]=p92 --data-urlencode arg[]=p93 --data-urlencode arg[]=p94 --data-urlencode arg[]=p95 --data-urlencode arg[]=p96 --data-urlencode arg[]=p97 --data-urlencode arg[]=p98 --data-urlencode arg[]=p99 https://aur.archlinux.org/rpc/",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p100 --data-urlencode arg[]=p101 --data-urlencode arg[]=p102 --data-urlencode arg[]=p103 --data-urlencode arg[]=p104 --data-urlencode arg[]=p105 --data-urlencode arg[]=p106 --data-urlencode arg[]=p107 --data-urlencode arg[]=p108 --data-urlencode arg[]=p109 --data-urlencode arg[]=p110 --data-urlencode arg[]=p111 --data-urlencode arg[]=p112 --data-urlencode arg[]=p113 --data-urlencode arg[]=p114 --data-urlencode arg[]=p115 --data-urlencode arg[]=p116 --data-urlencode arg[]=p117 --data-urlencode arg[]=p118 --data-urlencode arg[]=p119 --data-urlencode arg[]=p120 --data-urlencode arg[]=p121 --data-urlencode arg[]=p122 --data-urlencode arg[]=p123 --data-urlencode arg[]=p124 --data-urlencode arg[]=p125 --data-urlencode arg[]=p126 --data-urlencode arg[]=p127 --data-urlencode arg[]=p128 --data-urlencode arg[]=p129 --data-urlencode arg[]=p130 --data-urlencode arg[]=p131 --data-urlencode arg[]=p132 --data-urlencode arg[]=p133 --data-urlencode arg[]=p134 --data-urlencode arg[]=p135 --data-urlencode arg[]=p136 --data-urlencode arg[]=p137 --data-urlencode arg[]=p138 --data-urlencode arg[]=p139 --data-urlencode arg[]=p140 --data-urlencode arg[]=p141 --data-urlencode arg[]=p142 --data-urlencode arg[]=p143 --data-urlencode arg[]=p144 --data-urlencode arg[]=p145 --data-urlencode arg[]=p146 --data-urlencode arg[]=p147 --data-urlencode arg[]=p148 --data-urlencode arg[]=p149 --data-urlencode arg[]=p150 --data-urlencode arg[]=p151 --data-urlencode arg[]=p152 --data-urlencode arg[]=p153 --data-urlencode arg[]=p154 --data-urlencode arg[]=p155 --data-urlencode arg[]=p156 --data-urlencode arg[]=p157 --data-urlencode arg[]=p158 --data-urlencode arg[]=p159 --data-urlencode arg[]=p160 --data-urlencode arg[]=p161 --data-urlencode arg[]=p162 --data-urlencode arg[]=p163 --data-urlencode arg[]=p164 --data-urlencode arg[]=p165 --data-urlencode arg[]=p166 --data-urlencode arg[]=p167 --data-urlencode arg[]=p168 --data-urlencode arg[]=p169 --data-urlencode arg[]=p170 --data-urlencode arg[]=p171 --data-urlencode arg[]=p172 --data-urlencode arg[]=p173 --data-urlencode arg[]=p174 --data-urlencode arg[]=p175 --data-urlencode arg[]=p176 --data-urlencode arg[]=p177 --data-urlencode arg[]=p178 --data-urlencode arg[]=p179 --data-urlencode arg[]=p180 --data-urlencode arg[]=p181 --data-urlencode arg[]=p182 --data-urlencode arg[]=p183 --data-urlencode arg[]=p184 --data-urlencode arg[]=p185 --data-urlencode arg[]=p186 --data-urlencode arg[]=p187 --data-urlencode arg[]=p188 --data-urlencode arg[]=p189 --data-urlencode arg[]=p190 --data-urlencode arg[]=p191 --data-urlencode arg[]=p192 --data-urlencode arg[]=p193 --data-urlencode arg[]=p194 --data-urlencode arg[]=p195 --data-urlencode arg[]=p196 --data-urlencode arg[]=p197 --data-urlencode arg[]=p198 --data-urlencode arg[]=p199 https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (broken.code, &*broken.out, broken.calls.len()),
        (Some(10), "", 2)
    );
    assert_eq!(broken.events.len(), 0);
    sandbox.stand_in("curl", "printf partial; exit 22");
    let unreachable = sandbox.op("packages aur-search foo", &[]);
    assert_eq!(unreachable.events, NONE);
    assert_eq!(
        unreachable.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=search --data-urlencode by=name-desc --data-urlencode arg=foo https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!((unreachable.code, &*unreachable.out), (Some(10), ""));
}

#[test]
fn the_details_of_a_package_are_of_that_package_only() {
    let sandbox = Sandbox::new("packages-info");
    let answers = r#"case "$1 $3" in
        "-Si core/foo") echo 'Repository      : core' ;;
        "-Qq foo") echo foo ;;
        "-Qq sh") echo bash ;;
        "-Qq half") echo half ;;
        "-Qi foo") printf '%s\n' 'Name            : foo' 'Depends On      : glibc' \
            '                  bash' 'Licenses        : None' ;;
        *) echo "error: package '$3' was not found" >&2; exit 1 ;;
    esac"#;
    sandbox.stand_in("pacman", answers);
    let sync = sandbox.op("packages info sync core/foo", TRACED);
    assert_eq!(
        (sync.code, told(&sync.out)),
        (Some(0), vec![json!([["Repository", "core"]])])
    );
    assert_eq!(sync.calls, ["pacman -Si -- core/foo"]);
    assert_eq!(sync.events, ["cmd\tpacman -Si -- core/foo"]);
    let gone = sandbox.op("packages info sync core/gone", &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(gone.calls, ["pacman -Si -- core/gone"]);
    assert_eq!((gone.code, gone.events.len()), (Some(11), 0));

    let local = sandbox.op("packages info local foo", &[]);
    assert_eq!(local.events, NONE);
    let details = json!([
        ["Name", "foo"],
        ["Depends On", "glibc bash"],
        ["Licenses", "None"]
    ]);
    assert_eq!((local.code, told(&local.out)), (Some(0), vec![details]));
    assert_eq!(local.calls, ["pacman -Qq -- foo", "pacman -Qi -- foo"]);
    // A package that provides the name is another.
    let provided = sandbox.op("packages info local sh", &[]);
    assert_eq!(provided.events, NONE);
    assert_eq!((provided.code, &*provided.out), (Some(11), ""));
    assert_eq!(provided.calls, ["pacman -Qq -- sh"]);
    let missing = sandbox.op("packages info local gone", &[]);
    assert_eq!(missing.out, "");
    assert_eq!(missing.events, NONE);
    assert_eq!(missing.calls, ["pacman -Qq -- gone"]);
    assert_eq!((missing.code, &*missing.err), (Some(11), ""));
    let unread = sandbox.op("packages info local half", &[]);
    assert_eq!(unread.out, "");
    assert_eq!(unread.events, NONE);
    assert_eq!(unread.code, Some(11));
    assert_eq!(unread.calls, ["pacman -Qq -- half", "pacman -Qi -- half"]);
}

/// pacsort as it is called, in an order that does not depend on the one of its input.
const SORTED: &str = "LC_ALL=C /usr/bin/sort --reverse";

#[test]
fn the_versions_of_a_package_come_from_the_cache_and_the_archive() {
    let sandbox = Sandbox::new("packages-versions");
    let dir = sandbox.dir.display().to_string();
    sandbox.configured().stand_in("pacsort", SORTED);
    for file in [
        "foo-1.0-1-x86_64.pkg.tar.zst",
        "foo-1.0-1-x86_64.pkg.tar.zst.sig",
        "foo-0.7-1-any.pkg.tar.zst.sig",
        "foo-1.0-1-any.pkg.tar.xz",
        "foo-2:1.1-1-x86_64.pkg.tar.zst",
        "foo-bar-3.0-1-any.pkg.tar.zst",
        "foo-0.9-any.pkg.tar.zst",
        "foo-0.8-1-x86_64.pkg.tar",
        "foobar-1-1-any.pkg.tar.zst",
        "bar-1-1-any.pkg.tar.zst",
    ] {
        sandbox.file(&format!("pkg/{file}"), "");
    }
    let page = |status: &str, code: &str| {
        let lines = [
            r#"<a href="../">../</a>"#,
            r#"<a href="foo-1.0-1-x86_64.pkg.tar.zst">a</a><a href="foo-1.0-1-x86_64.pkg.tar.zst.sig">b</a>"#,
            r#"<a href="foo-1%3A0.9-2-x86_64.pkg.tar.zst">c</a> <a href="foo-1.2%2Bgit-1-any.pkg.tar.xz">d</a>"#,
            r#"<a href="foo-bar-3.0-1-any.pkg.tar.zst">e</a> <a href="foo-7-1-any.pkg.tar.Z">f</a>"#,
        ];
        let lines: Vec<String> = lines.iter().map(|line| format!("'{line}'")).collect();
        let body = format!(
            "printf '%s\\n' {}; printf '\\n{status}'; exit {code}",
            lines.join(" ")
        );
        sandbox.stand_in("curl", &body);
    };
    let archive = "https://archive.archlinux.org/packages/f/foo/";
    let cached = format!(
        "2:1.1-1\tcache\t{dir}/pkg/foo-2:1.1-1-x86_64.pkg.tar.zst\n\
         1.0-1\tcache\t{dir}/pkg/foo-1.0-1-any.pkg.tar.xz\n"
    );

    page("200", "0");
    let both = sandbox.op("packages versions foo", TRACED);
    assert_eq!(both.code, Some(0));
    assert_eq!(
        told(&both.out),
        versions(&format!(
            "2:1.1-1\tcache\t{dir}/pkg/foo-2:1.1-1-x86_64.pkg.tar.zst\n\
             1:0.9-2\tarchive\t{archive}foo-1%3A0.9-2-x86_64.pkg.tar.zst\n\
             1.2+git-1\tarchive\t{archive}foo-1.2%2Bgit-1-any.pkg.tar.xz\n\
             1.0-1\tcache\t{dir}/pkg/foo-1.0-1-any.pkg.tar.xz\n"
        ))
    );
    assert_eq!(
        both.calls,
        [
            "pacman-conf CacheDir".to_string(),
            format!("{FETCH} --write-out \\n%{{http_code}} {archive}"),
            "pacsort --reverse".to_string(),
        ]
    );
    assert_eq!(
        both.events,
        [
            "cmd\tpacman-conf CacheDir".to_string(),
            format!("cmd\t{FETCH} --write-out '\\n%{{http_code}}' {archive}"),
            "cmd\tpacsort --reverse".to_string(),
        ]
    );

    // Not found means the package was never in an official repository.
    page("404", "22");
    let never = sandbox.op("packages versions foo", &[]);
    assert_eq!(never.events, NONE);
    assert_eq!(
        never.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
            "pacsort --reverse"
        ]
    );
    assert_eq!((never.code, told(&never.out)), (Some(0), versions(&cached)));
    for (status, code) in [("500", "22"), ("000", "6"), ("404", "7")] {
        page(status, code);
        let unreachable = sandbox.op("packages versions foo", &[]);
        assert_eq!(unreachable.events, NONE);
        assert_eq!(
            unreachable.calls,
            [
                "pacman-conf CacheDir",
                "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
                "pacsort --reverse"
            ]
        );
        assert_eq!(unreachable.code, Some(0), "{status}");
        assert_eq!(
            told(&unreachable.out),
            versions(&format!("failed\tarchive\n{cached}")),
            "{status}"
        );
    }

    page("404", "22");
    let unknown = sandbox.op("packages versions fo", &[]);
    assert_eq!(
        unknown.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/fo/"
        ]
    );
    assert_eq!(unknown.events, NONE);
    assert_eq!((unknown.code, told(&unknown.out)), (Some(0), versions("")));
    assert!(unknown.calls[1].ends_with(" https://archive.archlinux.org/packages/f/fo/"));

    sandbox.stand_in("pacsort", "exit 3");
    let unsorted = sandbox.op("packages versions foo", &[]);
    assert_eq!(
        unsorted.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
            "pacsort --reverse"
        ]
    );
    assert_eq!(
        (unsorted.code, &*unsorted.out, &unsorted.events[..]),
        (Some(1), "", &["fail\t3".to_string()][..])
    );
    // A cache that cannot be listed leaves the archive.
    sandbox.stand_in("pacman-conf", "exit 1");
    sandbox.stand_in("pacsort", SORTED);
    page("200", "0");
    let remote = sandbox.op("packages versions foo", &[]);
    let listed = versions(
        "1:0.9-2\tarchive\thttps://archive.archlinux.org/packages/f/foo/foo-1%3A0.9-2-x86_64.pkg.tar.zst\n\
         1.2+git-1\tarchive\thttps://archive.archlinux.org/packages/f/foo/foo-1.2%2Bgit-1-any.pkg.tar.xz\n\
         1.0-1\tarchive\thttps://archive.archlinux.org/packages/f/foo/foo-1.0-1-x86_64.pkg.tar.zst\n",
    );
    assert_eq!(told(&remote.out), listed);
    assert_eq!(remote.events, NONE);
    assert_eq!(
        remote.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
            "pacsort --reverse"
        ]
    );
    assert_eq!((remote.code, remote.events.len()), (Some(0), 0));
}

#[test]
fn what_is_no_package_name_reaches_neither_the_cache_nor_the_archive() {
    let sandbox = Sandbox::new("packages-versions-refused");
    sandbox.configured().stand_in("curl", "printf '\\n200'");
    for name in ["a[1-3]", "../x", "a/b", "-a", ".a", "a b", "a?b", ""] {
        let refused = sandbox.op_of("packages versions", &[name], &[]);
        assert_eq!(refused.calls, NONE, "{name}");
        assert_eq!(
            (refused.code, &*refused.out, &refused.events[..]),
            (Some(1), "", &["fail\t1".to_string()][..]),
            "{name}"
        );
        assert_eq!(refused.err, format!("{name}: not offered\n"), "{name}");
    }
}

#[test]
fn unmet_dependencies_are_those_no_repository_provides() {
    let mut sandbox = Sandbox::new("packages-unmet");
    sandbox.input = true;
    let answers = r#"case "$1" in
        -T) MISSING ;;
        -Sddp)
            /usr/bin/readlink /proc/self/fd/0 >>"${0%/bin/*}/calls"
            echo noise; echo noise >&2
            [ "${!#}" = 'b>=2' ]
            ;;
    esac"#;
    let missing = |told: &str| sandbox.stand_in("pacman", &answers.replace("MISSING", told));
    missing(r"printf '%s\n' 'b>=2' 'c: d'; exit 127");
    let deps = ["a", "b>=2", "c: d"];
    let unmet = sandbox.op_of("packages unmet", &deps, TRACED);
    assert_eq!(sandbox.tree(), []);
    assert_eq!((unmet.code, &*unmet.err), (Some(0), ""));
    assert_eq!(told(&unmet.out), [json!(["c: d"])]);
    let provided = "pacman -Sddp --noconfirm --print-format %n --";
    assert_eq!(
        unmet.calls,
        [
            "pacman -T -- a b>=2 c: d",
            &format!("{provided} b>=2"),
            "/dev/null",
            &format!("{provided} c: d"),
            "/dev/null",
        ]
    );
    assert_eq!(
        unmet.events,
        [
            "cmd\tpacman -T -- a 'b>=2' 'c: d'",
            &format!("cmd\t{provided} 'b>=2'"),
            &format!("cmd\t{provided} 'c: d'"),
        ]
    );

    missing("true");
    let met = sandbox.op_of("packages unmet", &deps, &[]);
    assert_eq!(met.events, NONE);
    assert_eq!(met.calls, ["pacman -T -- a b>=2 c: d"]);
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (met.code, told(&met.out), met.calls.len()),
        (Some(0), vec![json!([])], 1)
    );
    missing("echo c; exit 1");
    let failed = sandbox.op_of("packages unmet", &deps, &[]);
    assert_eq!(
        failed.calls,
        [
            "pacman -T -- a b>=2 c: d",
            "pacman -Sddp --noconfirm --print-format %n -- c",
            "/dev/null"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (failed.code, &*failed.out, &failed.events[..]),
        (Some(1), "", &["fail\t1".to_string()][..])
    );
}

#[test]
fn a_review_shows_every_file_as_it_is_built() {
    let mut sandbox = Sandbox::new("packages-review");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo '# $Format:evil$ ¥' >PKGBUILD
        echo hidden >foo.install
        echo dash >-
        echo break >$'logo.png\nx.install'
        ln -s foo.install link.install
        { yes | head -n 100000; printf '\0'; } >late.sh
        : >empty
        echo 'install = .SRCINFO' >.SRCINFO
        echo a >sub-a
        mkdir sub
        printf 'no end\r\n\nof line' >sub/PKGBUILD
        commit
        echo '* export-ignore export-subst working-tree-encoding=SHIFT_JIS' >.gitattributes
        commit .gitattributes
        ln -s foo.git ../clone.git"#,
    );
    let dir = sandbox.dir.display().to_string();
    let commit = commit_of(&sandbox, "HEAD");
    let files = [
        "PKGBUILD\n\t# $Format:evil$ ¥",
        "-\n\tdash",
        ".SRCINFO\n\tinstall = .SRCINFO",
        ".gitattributes\n\t* export-ignore export-subst working-tree-encoding=SHIFT_JIS",
        "empty",
        "foo.install\n\thidden",
        "late.sh\nbinary",
        "link.install\nbinary",
        "logo.png?x.install\n\tbreak",
        "sub-a\n\ta",
        "sub/PKGBUILD\n\tno end\r\n\t\n\tof line",
    ];
    let files: String = files.iter().map(|f| format!("file\t{f}\n")).collect();
    let env = with(&hostile, TRACED);
    let work = format!("{dir}/tmp/tmp.*");
    for name in ["foo", "clone"] {
        let shown = sandbox.op_of("packages pkgbuild", &[name], &env);
        assert_eq!(shown.code, Some(0), "{}", shown.err);
        assert_eq!(shown.out, format!("commit\t{commit}\n{files}"), "{name}");
        let calls = [
            format!("git -C {work} hash-object -t tree /dev/null"),
            cloned(&work, EMPTY_TREE).replace("foo", name),
            "git rev-parse HEAD".to_string(),
        ];
        assert_eq!(shown.calls, calls, "{name}");
        assert_eq!(shown.events, calls.map(|call| format!("cmd\t{call}")));
        assert_eq!(sandbox.tree(), []);
    }

    // A package the AUR does not have.
    let unknown = sandbox.op_of("packages pkgbuild", &["bar"], &env);
    assert_eq!(
        unknown.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc642cb6eb9a060e54bf8d69288fbee4904 -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/bar.git {dir}/tmp/tmp.*/bar"
            )
        ]
    );
    assert_eq!(
        unknown.events,
        [
            &*format!("cmd\tgit -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "cmd\ttimeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc642cb6eb9a060e54bf8d69288fbee4904 -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/bar.git {dir}/tmp/tmp.*/bar"
            )
        ]
    );
    assert_eq!((unknown.code, &*unknown.out), (Some(10), ""));
    assert!(unknown.err.contains("bar.git"), "{}", unknown.err);
    assert_eq!(sandbox.tree(), []);
}

/// `timeout` ends git, but not the program git leaves the request to.
#[test]
fn a_clone_without_an_answer_ends_at_its_limit() {
    let mut sandbox = Sandbox::new("packages-clone");
    sandbox.input = true;
    let dir = sandbox.dir.display().to_string();
    let work = format!("{dir}/tmp/tmp.*");
    sandbox.stand_in("git", "echo 4b825dc");
    let unanswered = r#"/usr/bin/readlink /proc/self/fd/0 >>"${0%/bin/*}/calls"
        /usr/bin/sleep 30 &
        echo no answer; echo at all >&2; exit 124"#;
    sandbox.stand_in("timeout", unanswered);
    let started = std::time::Instant::now();
    let ended = sandbox.op_of("packages pkgbuild", &["foo"], TRACED);
    assert_eq!(
        ended.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/foo.git {dir}/tmp/tmp.*/foo"
            ),
            "/dev/null"
        ]
    );
    assert!(started.elapsed() < LONG);
    assert_eq!(
        (ended.code, &*ended.out, &*ended.err),
        (Some(10), "", "no answer\nat all\n")
    );
    let calls = [
        format!("git -C {work} hash-object -t tree /dev/null"),
        cloned(&work, "4b825dc"),
    ];
    assert_eq!(ended.calls[..2], calls);
    assert_eq!(ended.calls[2..], ["/dev/null"]);
    assert_eq!(ended.events, calls.map(|call| format!("cmd\t{call}")));
    assert_eq!(sandbox.tree(), []);

    // A clone that left no folder, and one that is no repository.
    sandbox.stand_in("timeout", "exit 0");
    let absent = sandbox.op_of("packages pkgbuild", &["foo"], &[]);
    assert_eq!(
        absent.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/foo.git {dir}/tmp/tmp.*/foo"
            )
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (absent.code, &*absent.out, &absent.events[..]),
        (Some(1), "", &["fail\t127".to_string()][..])
    );
    sandbox.stand_in("timeout", r#"/usr/bin/mkdir "${!#}""#);
    let refuses = r#"if [ "$1" = rev-parse ]; then exit 128; fi; echo 4b825dc"#;
    sandbox.stand_in("git", refuses);
    let empty = sandbox.op_of("packages pkgbuild", &["foo"], &[]);
    assert_eq!(
        empty.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/foo.git {dir}/tmp/tmp.*/foo"
            ),
            "git rev-parse HEAD"
        ]
    );
    assert_eq!(
        (empty.code, &*empty.out, &empty.events[..]),
        (Some(1), "", &["fail\t128".to_string()][..])
    );
    assert_eq!(empty.calls[2..], ["git rev-parse HEAD"]);
    assert_eq!(sandbox.tree(), []);
}

#[test]
fn packages_are_installed_from_their_source_on_a_system_up_to_date() {
    let sandbox = Sandbox::new("packages-install");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    for helper in ["paru", "yay"] {
        sandbox.stand_in(
            helper,
            r#"echo "pins ${SM_PINS-none}" >>"${0%/bin/*}/calls""#,
        );
    }
    up_to_date(&sandbox, "echo 'linux 6.1 -> 6.2'");
    for source in ["repo", "aur"] {
        let behind = sandbox.op(&format!("packages install {source} a"), &[]);
        assert_eq!(behind.out, "");
        assert_eq!(behind.events, NONE);
        assert_eq!(
            (behind.code, behind.events.len()),
            (Some(13), 0),
            "{source}"
        );
        assert_eq!(behind.calls, ["pacman -Qu"], "{source}");
    }

    up_to_date(&sandbox, "exit 1");
    let repo = sandbox.op("packages install repo core/a b", RUN);
    assert_eq!(repo.out, "");
    assert_eq!(
        repo.calls,
        [
            "systemd-inhibit --list",
            "pacman -Qu",
            "sudo pacman -S --needed -- core/a b"
        ]
    );
    assert_eq!(repo.code, Some(0));
    let installed = "sudo pacman -S --needed -- core/a b";
    assert_eq!(repo.calls[1..], ["pacman -Qu", installed]);
    assert_eq!(
        repo.events,
        ["cmd\tpacman -Qu", &format!("cmd\t{installed}")]
    );

    let paru = [("aur", "paru")];
    sandbox.stand_in("pgrep", "echo 4711");
    let building = sandbox.op("packages install aur a", &paru);
    assert_eq!(building.events, NONE);
    assert_eq!((building.code, &*building.out), (Some(14), ""));
    assert_eq!(building.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    sandbox.stand_in("pgrep", "exit 2");
    let unknown = sandbox.op("packages install aur a", &paru);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(unknown.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    assert_eq!(unknown.events, ["fail\t2"]);

    sandbox.stand_in("pgrep", "exit 1");
    let built = sandbox.op("packages install aur a b", &[paru[0], TRACED[0]]);
    assert_eq!(built.out, "");
    assert_eq!(
        built.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a aur/b",
            "pins none"
        ]
    );
    assert_eq!(built.code, Some(0));
    let asked = ["pacman -Qu", "pgrep -x makepkg"];
    let sync = "paru --skipreview -S -- aur/a aur/b";
    assert_eq!(built.calls[..2], asked);
    assert_eq!(built.calls[2..], [sync, "pins none"]);
    assert_eq!(
        built.events,
        [asked[0], asked[1], sync].map(|call| format!("cmd\t{call}"))
    );
    let yay = sandbox.op("packages install aur a", &[("aur", "yay")]);
    assert_eq!((yay.code, &*yay.out), (Some(0), ""));
    assert_eq!(yay.events, NONE);
    assert_eq!(
        yay.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "yay --answerclean None --answerdiff None --answeredit None -S -- aur/a",
            "pins none"
        ]
    );
    assert_eq!(
        yay.calls[2],
        "yay --answerclean None --answerdiff None --answeredit None -S -- aur/a"
    );

    // In verbose output the person answers the helper on the terminal of the run.
    let asking = [paru[0], ("terminal", "on")];
    let answered = sandbox.op("packages install aur a", &asking);
    assert_eq!((answered.code, &*answered.out), (Some(0), ""));
    assert_eq!(
        answered.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a",
            "pins none"
        ]
    );
    assert_eq!(answered.events, ["terminal\ton", "terminal\toff"]);
    sandbox.stand_in("paru", "exit 5");
    let failed = sandbox.op("packages install aur a", &asking);
    assert_eq!(failed.out, "");
    assert_eq!(
        failed.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a"
        ]
    );
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["terminal\ton", "terminal\toff", "fail\t5"]);
    let failed = sandbox.op("packages install aur a", &[paru[0], TRACED[0]]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(
        failed.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            "cmd\tparu --skipreview -S -- aur/a",
            "fail\t5"
        ]
    );
    assert_eq!(
        failed.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a"
        ]
    );
    assert_eq!(
        failed.events[2..],
        ["cmd\tparu --skipreview -S -- aur/a", "fail\t5"]
    );
    // No helper chosen.
    let none = sandbox.op("packages install aur a", &[]);
    assert_eq!(none.out, "");
    assert_eq!(none.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    assert_eq!(
        (none.code, &none.events[..]),
        (Some(1), &["fail\t127".to_string()][..])
    );

    sandbox.stand_in("sudo", "exit 6");
    let refused = sandbox.op("packages install repo a", &[]);
    assert_eq!((refused.code, &*refused.out), (Some(1), ""));
    assert_eq!(
        refused.calls,
        ["pacman -Qu", "sudo pacman -S --needed -- a"]
    );
    assert_eq!(refused.events, ["fail\t6"]);
    let kept = sandbox.op("packages remove a b", RUN);
    assert_eq!((kept.code, &*kept.out), (Some(1), ""));
    assert_eq!(
        kept.calls,
        ["systemd-inhibit --list", "sudo pacman -Rns -- a b"]
    );
    assert_eq!(kept.calls[1..], ["sudo pacman -Rns -- a b"]);
    assert_eq!(kept.events, ["cmd\tsudo pacman -Rns -- a b", "fail\t6"]);
    sandbox.stand_in("sudo", "exit 0");
    let removed = sandbox.op("packages remove a", &[]);
    assert_eq!(removed.out, "");
    assert_eq!(removed.events, NONE);
    assert_eq!(
        (removed.code, &removed.calls[..]),
        (Some(0), &["sudo pacman -Rns -- a".to_string()][..])
    );
}

#[test]
fn a_change_installs_first_and_removes_only_what_is_still_there() {
    let sandbox = Sandbox::new("packages-change");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("paru", "exit 0");
    up_to_date(&sandbox, "exit 1");
    let paru = [("aur", "paru"), TRACED[0]];
    let all = "packages change remove:c repo:core/a aur:b remove:gone repo:d remove:x";
    let changed = sandbox.op(all, &paru);
    assert_eq!(changed.out, "");
    assert_eq!(changed.code, Some(0));
    let ran = [
        "pacman -Qu",
        "pgrep -x makepkg",
        "sudo pacman -S --needed -- core/a d",
        "paru --skipreview -S -- aur/b",
        "pacman -Qq",
        "sudo pacman -Rns -- c x",
    ];
    assert_eq!(changed.calls, ran);
    assert_eq!(changed.events, ran.map(|call| format!("cmd\t{call}")));

    // Removing alone asks neither for pending updates nor for a build.
    let removed = sandbox.op("packages change remove:c", &[]);
    assert_eq!((removed.code, &*removed.out), (Some(0), ""));
    assert_eq!(removed.events, NONE);
    assert_eq!(removed.calls, [ran[4], "sudo pacman -Rns -- c"]);
    let gone = sandbox.op("packages change remove:gone remove:", &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(
        (gone.code, &gone.calls[..]),
        (Some(0), &[ran[4].to_string()][..])
    );
    let nothing = sandbox.op("packages change", &[]);
    assert_eq!(nothing.out, "");
    assert_eq!(nothing.events, NONE);
    assert_eq!(
        (nothing.code, &nothing.calls[..]),
        (Some(0), &[ran[4].to_string()][..])
    );

    sandbox.stand_in("pgrep", "exit 0");
    let repo = sandbox.op("packages change repo:a remove:c", &[]);
    assert_eq!((repo.code, &*repo.out), (Some(0), ""));
    assert_eq!(repo.events, NONE);
    assert_eq!(
        repo.calls,
        [
            ran[0],
            "sudo pacman -S --needed -- a",
            ran[4],
            "sudo pacman -Rns -- c"
        ]
    );
    let building = sandbox.op("packages change repo:a aur:b remove:c", &paru);
    assert_eq!(building.out, "");
    assert_eq!(
        building.events,
        ["cmd\tpacman -Qu", "cmd\tpgrep -x makepkg"]
    );
    assert_eq!(
        (building.code, &building.calls[..]),
        (
            Some(14),
            &ran[..2].iter().map(|c| c.to_string()).collect::<Vec<_>>()[..]
        )
    );
    sandbox.stand_in("pgrep", "exit 3");
    let unknown = sandbox.op("packages change aur:b", &paru);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(
        unknown.events,
        ["cmd\tpacman -Qu", "cmd\tpgrep -x makepkg", "fail\t3"]
    );
    assert_eq!(unknown.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    assert_eq!(unknown.events[2..], ["fail\t3"]);

    sandbox.stand_in("pgrep", "exit 1");
    up_to_date(&sandbox, "echo 'linux 6.1 -> 6.2'");
    for change in ["repo:a remove:c", "aur:b"] {
        let behind = sandbox.op(&format!("packages change {change}"), &paru);
        assert_eq!(behind.out, "");
        assert_eq!(behind.events, ["cmd\tpacman -Qu"]);
        assert_eq!(
            (behind.code, &behind.calls[..]),
            (Some(13), &[ran[0].to_string()][..])
        );
    }
    let removed = sandbox.op("packages change remove:c", &[]);
    assert_eq!(removed.out, "");
    assert_eq!(removed.events, NONE);
    assert_eq!(removed.calls, ["pacman -Qq", "sudo pacman -Rns -- c"]);
    assert_eq!(removed.code, Some(0));

    // What fails ends the change before anything is removed.
    up_to_date(&sandbox, "exit 1");
    sandbox.stand_in("paru", "exit 5");
    let unbuilt = sandbox.op("packages change repo:a aur:b remove:c", &paru);
    assert_eq!(
        unbuilt.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "sudo pacman -S --needed -- a",
            "paru --skipreview -S -- aur/b"
        ]
    );
    assert_eq!(unbuilt.out, "");
    assert_eq!(
        unbuilt.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            "cmd\tsudo pacman -S --needed -- a",
            "cmd\tparu --skipreview -S -- aur/b",
            "fail\t5"
        ]
    );
    assert_eq!(unbuilt.code, Some(1));
    assert_eq!(unbuilt.events[4..], ["fail\t5"]);
    sandbox.stand_in("sudo", "exit 6");
    let refused = sandbox.op("packages change repo:a aur:b remove:c", &paru);
    assert_eq!((refused.code, &*refused.out), (Some(1), ""));
    assert_eq!(
        refused.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            "cmd\tsudo pacman -S --needed -- a",
            "fail\t6"
        ]
    );
    assert_eq!(
        refused.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "sudo pacman -S --needed -- a"
        ]
    );
    assert_eq!(refused.events[3..], ["fail\t6"]);
    sandbox.stand_in("pacman", "exit 7");
    let unlisted = sandbox.op("packages change remove:c", &[]);
    assert_eq!(unlisted.out, "");
    assert_eq!(unlisted.calls, ["pacman -Qq"]);
    assert_eq!(
        (unlisted.code, &unlisted.events[..]),
        (Some(1), &["fail\t7".to_string()][..])
    );
}

#[test]
fn a_downgrade_takes_only_files_of_the_cache_and_the_archive() {
    let sandbox = Sandbox::new("packages-downgrade");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pacman-conf", r"printf '%s\n' /old ' /cache/pkg/ '");
    let downgrade = |file: &str| {
        let outcome = sandbox.op_of("packages downgrade", &[file], TRACED);
        assert_eq!((&*outcome.out, sandbox.tree().len()), ("", 0), "{file}");
        outcome
    };
    let cached = "/cache/pkg/foo-1:1-1-any.pkg.tar.zst";
    let taken = downgrade(cached);
    assert_eq!(taken.code, Some(0));
    let installed = format!("sudo pacman -U -- {cached}");
    assert_eq!(taken.calls, ["pacman-conf CacheDir", &installed]);
    assert_eq!(
        taken.events,
        ["cmd\tpacman-conf CacheDir", &format!("cmd\t{installed}")]
    );
    let archived = "https://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst";
    let taken = downgrade(archived);
    assert_eq!(taken.code, Some(0));
    let fetched = format!("sudo pacman -U -- {archived}");
    assert_eq!(taken.calls, [&*fetched]);
    assert_eq!(taken.events, [format!("cmd\t{fetched}")]);
    let old = "sudo pacman -U -- /old/foo-1-1-any.pkg.tar.zst";
    let taken = downgrade("/old/foo-1-1-any.pkg.tar.zst");
    assert_eq!(taken.code, Some(0));
    assert_eq!(taken.calls, ["pacman-conf CacheDir", old]);
    assert_eq!(
        taken.events,
        ["cmd\tpacman-conf CacheDir", &format!("cmd\t{old}")]
    );

    for file in [
        "/tmp/foo-1-1-any.pkg.tar.zst",
        "foo-1-1-any.pkg.tar.zst",
        "/cache/pkg/new/foo-1-1-any.pkg.tar.zst",
        "/cache/pkg/../foo-1-1-any.pkg.tar.zst",
        "/cache/pkg//foo-1-1-any.pkg.tar.zst",
        "/cache/pkg",
        "/cache/foo-1-1-any.pkg.tar.zst",
        "/tmp/new\n/cache/pkg/foo-1-1-any.pkg.tar.zst",
        "/cache/pkg\n/foo-1-1-any.pkg.tar.zst",
        "http://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
        "https://archive.archlinux.org.example.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
        "https://archive.archlinux.org/package/foo-1-1-any.pkg.tar.zst",
        "",
    ] {
        let refused = downgrade(file);
        assert_eq!(refused.code, Some(1), "{file}");
        assert_eq!(
            refused.events,
            ["cmd\tpacman-conf CacheDir", "fail\t1"],
            "{file}"
        );
        assert_eq!(refused.calls, ["pacman-conf CacheDir"], "{file}");
    }

    // No cache named, none offered.
    sandbox.stand_in("pacman-conf", "exit 1");
    let unnamed = downgrade(cached);
    assert_eq!(unnamed.code, Some(1));
    assert_eq!(unnamed.calls, ["pacman-conf CacheDir"]);
    assert_eq!(unnamed.events, ["cmd\tpacman-conf CacheDir", "fail\t1"]);
    let taken = downgrade(archived);
    assert_eq!(
        (taken.code, &taken.calls[..]),
        (Some(0), &[fetched.clone()][..])
    );
    assert_eq!(taken.events, [format!("cmd\t{fetched}")]);
    sandbox.stand_in("sudo", "exit 6");
    let failed = downgrade(archived);
    assert_eq!(
        (failed.code, &failed.calls[..]),
        (Some(1), &[fetched.clone()][..])
    );
    assert_eq!(failed.events, [&*format!("cmd\t{fetched}"), "fail\t6"]);
}

/// A helper that notes what it finds laid out for its builds.
const LAID_OUT: &str = r#"{
    echo "pins ${SM_PINS-none}"
    [ -n "${SM_PINS:-}" ] || exit 0
    cd "$SM_PINS" || exit 1
    while IFS= read -r file; do
        if [ -d "$file" ]; then echo "$file/"; else echo "$file $(/usr/bin/cat "$file")"; fi
    done < <(/usr/bin/find . -mindepth 1 | LC_ALL=C /usr/bin/sort)
    /usr/bin/stat -c 'mode %a' */PKGBUILD
    if [ -x ../makepkg ]; then echo "makepkg beside"; fi
} >>"${0%/bin/*}/calls" 2>&1"#;

#[test]
fn what_was_reviewed_is_laid_out_for_the_helper() {
    let sandbox = Sandbox::new("packages-pins");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    up_to_date(&sandbox, "exit 1");
    for helper in ["paru", "yay", "pikaur"] {
        sandbox.stand_in(helper, LAID_OUT);
    }
    let edited = sandbox.file("edited", "mine");
    std::fs::set_permissions(&edited, std::fs::Permissions::from_mode(0o600)).unwrap();
    let edited = edited.display().to_string();
    let reviewed = [
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        &edited,
        "--pin",
        "bar",
        "1234000000000000000000000000000000000000",
        &edited,
        "--pin",
        "foo",
        "beef000000000000000000000000000000000000",
        "",
    ];
    let install = |packages: &[&str], env: &[(&str, &str)]| {
        let args = [&reviewed[..], packages].concat();
        let outcome = sandbox.op_of("packages install", &args, env);
        assert_eq!((&*outcome.out, sandbox.tree().len()), ("", 0));
        outcome
    };
    let checked = ["pacman -Qu", "pgrep -x makepkg"];
    let paru = [("aur", "paru"), TRACED[0]];
    let built = install(&["aur", "foo", "bar"], &paru);
    assert_eq!(built.code, Some(0), "{}", built.err);
    let work = format!("{dir}/tmp/tmp.*");
    let sync = format!(
        "paru --skipreview --makepkg {work}/makepkg --redownload=all -S -- aur/foo aur/bar"
    );
    assert_eq!(
        built.calls[2..],
        [
            &*sync,
            &format!("pins {work}/pins"),
            "./bar/",
            "./bar/PKGBUILD mine",
            "./bar/commit 1234000000000000000000000000000000000000",
            "./foo/",
            "./foo/commit beef000000000000000000000000000000000000",
            "mode 644",
            "makepkg beside",
        ]
    );
    assert_eq!(built.calls[..2], checked);
    assert_eq!(built.events[2..], [format!("cmd\t{sync}")]);
    assert_eq!(
        built.events[..2],
        checked.map(|call| format!("cmd\t{call}"))
    );
    assert_eq!(sandbox.tree(), []);
    let yay = install(&["aur", "foo"], &[("aur", "yay")]);
    assert_eq!(
        yay.calls[2],
        format!(
            "yay --answerclean None --answerdiff None --answeredit None \
             --makepkg {work}/makepkg --redownloadall -S -- aur/foo"
        )
    );
    assert_eq!((yay.code, &yay.events[..]), (Some(0), &[][..]));
    assert_eq!(yay.calls[..2], checked);
    assert_eq!(yay.calls[3..], built.calls[3..]);
    // Every program started after it finds what was reviewed, a repository install too.
    sandbox.stand_in(
        "sudo",
        r#"echo "pins ${SM_PINS-none}" >>"${0%/bin/*}/calls""#,
    );
    let repo = install(&["repo", "a"], &[]);
    assert_eq!(
        repo.calls[1..],
        ["sudo pacman -S --needed -- a", &format!("pins {work}/pins")]
    );
    assert_eq!((repo.code, &repo.events[..]), (Some(0), &[][..]));
    assert_eq!(repo.calls[0], checked[0]);

    // A helper that came to a package nobody reviewed ends the operation, however it ended.
    for ended in ["exit 0", "exit 5"] {
        let unreviewed = format!(r#"/usr/bin/touch "$SM_PINS/.unreviewed"; {ended}"#);
        sandbox.stand_in("paru", &unreviewed);
        let refused = install(&["aur", "foo", "baz"], &paru);
        assert_eq!((refused.code, &*refused.out), (Some(15), ""), "{ended}");
        let beside = sync.replace("aur/bar", "aur/baz");
        assert_eq!(refused.calls, [checked[0], checked[1], &beside], "{ended}");
        let traced = refused.calls.iter().map(|call| format!("cmd\t{call}"));
        assert_eq!(refused.events, traced.collect::<Vec<_>>(), "{ended}");
        assert_eq!(sandbox.tree(), []);
    }
    let changed = [&reviewed[..], &["aur:foo", "remove:c"]].concat();
    let refused = sandbox.op_of("packages change", &changed, &paru);
    assert_eq!(
        refused.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            &*format!(
                "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(refused.out, "");
    assert_eq!(
        refused.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            &*format!(
                "cmd\tparu --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(refused.code, Some(15));

    // A helper that is neither builds nothing where a review came with it.
    let other = [("aur", "pikaur")];
    let args = [&reviewed[..], &["aur", "foo"]].concat();
    let unbuilt = sandbox.op_of("packages install", &args, &other);
    assert_eq!(unbuilt.out, "");
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (unbuilt.code, &unbuilt.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert_eq!(unbuilt.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    let plain = sandbox.op("packages install aur foo", &other);
    assert_eq!((plain.code, &*plain.out), (Some(0), ""));
    assert_eq!(plain.events, NONE);
    assert_eq!(
        plain.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "pikaur -S -- aur/foo",
            "pins none"
        ]
    );
    assert_eq!(plain.calls[2..], ["pikaur -S -- aur/foo", "pins none"]);
}

#[test]
fn what_was_reviewed_is_laid_out_behind_the_password() {
    let sandbox = Sandbox::new("packages-pins-order");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("paru", "exit 0");
    up_to_date(&sandbox, "exit 1");
    let env = [RUN, &[("password", "on"), ("aur", "paru")]].concat();
    let validated = [
        "systemd-inhibit --list",
        "sudo --stdin --prompt=[sudo] password (system-manager): ",
        " --validate",
    ];
    // A file that is not there ends the run before its first program.
    let missing = [
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        "/nowhere/PKGBUILD",
        "aur",
        "foo",
    ];
    let unlaid = sandbox.op_of("packages install", &missing, &env);
    assert_eq!(unlaid.out, "");
    assert_eq!(unlaid.code, Some(1));
    assert_eq!(unlaid.events, ["settled", "fail\t1"]);
    assert_eq!(unlaid.calls, validated);
    assert_eq!(sandbox.tree(), []);

    let lacking: [&[&str]; 4] = [
        &["--pin"],
        &["--pin", "foo"],
        &["--pin", "foo", "c0ffee0000000000000000000000000000000000"],
        &[
            "--pin",
            "foo",
            "c0ffee0000000000000000000000000000000000",
            "",
            "--pin",
            "bar",
            "1234000000000000000000000000000000000000",
        ],
    ];
    // A package without a name is none.
    let nameless = [
        "--pin",
        "",
        "c0ffee0000000000000000000000000000000000",
        "",
        "aur",
        "foo",
    ];
    let refused = sandbox.op_of("packages install", &nameless, &env);
    assert_eq!(refused.out, "");
    assert_eq!(refused.events, NONE);
    assert_eq!(refused.calls, NONE);
    assert_eq!(
        (refused.code, refused.calls.len(), refused.events.len()),
        (Some(2), 0, 0),
        "{}",
        refused.err
    );
    assert_eq!(sandbox.tree(), []);
    for words in lacking {
        let refused = sandbox.op_of("packages install", words, &env);
        assert_eq!(refused.out, "");
        assert_eq!(refused.events, NONE);
        assert_eq!(refused.calls, NONE);
        assert_eq!(sandbox.tree(), []);
        assert_eq!(
            (refused.code, refused.calls.len(), refused.events.len()),
            (Some(2), 0, 0),
            "{words:?}"
        );
        assert_eq!(refused.err, "--pin needs a base, a commit and a file\n");
    }
    // An operation that is none is told first.
    let unknown = sandbox.op("packages nothing --pin foo", &env);
    assert_eq!(unknown.out, "");
    assert_eq!(unknown.events, NONE);
    assert_eq!(unknown.calls, NONE);
    assert_eq!(unknown.code, Some(2));
    assert!(unknown.err.contains("no operation"), "{}", unknown.err);

    let pinned = [
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        "",
        "aur",
        "foo",
    ];
    let built = sandbox.op_of("packages install", &pinned, &env);
    assert_eq!(
        built.events,
        [
            "settled",
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            &*format!(
                "cmd\tparu --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(built.out, "");
    assert_eq!(
        built.calls,
        [
            "systemd-inhibit --list",
            "sudo --stdin --prompt=[sudo] password (system-manager): ",
            " --validate",
            "pacman -Qu",
            "pgrep -x makepkg",
            &*format!(
                "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(built.code, Some(0));
    assert_eq!(built.calls[..3], validated);
    assert_eq!(built.events[0], "settled");
    assert_eq!(built.events.len(), 4, "{:?}", built.events);
}

/// makepkg that names an archive or shows the PKGBUILD it would build, and notes how pacman
/// would be given the password.
const MAKEPKG: &str = r#"echo "auth ${PACMAN_AUTH-none}" >>"${0%/bin/*}/calls"
case "$1" in
    --packagelist) echo "$PWD/${PWD##*/}-1-1-any.pkg.tar.zst" ;;
    *) /usr/bin/cat PKGBUILD ;;
esac"#;

#[test]
fn a_helper_builds_through_the_program_from_the_commit_shown() {
    let mut sandbox = Sandbox::new("packages-build");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo '# $Format:evil$' >PKGBUILD
        echo 'PKGBUILD export-subst' >.gitattributes
        commit
        echo unseen >PKGBUILD
        commit"#,
    );
    let dir = sandbox.dir.display().to_string();
    let shown = commit_of(&sandbox, "HEAD~");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("paru", HELPER);
    sandbox.stand_in("makepkg", MAKEPKG);
    up_to_date(&sandbox, "exit 1");
    let mine = sandbox.file("mine", "mine\n").display().to_string();
    let env = with(&hostile, &[("aur", "paru"), ("password", "on")]);
    let install = |args: &[&str]| {
        let outcome = sandbox.op_of("packages install", args, &env);
        assert_eq!(outcome.events, ["settled"]);
        assert_eq!(sandbox.tree(), []);
        outcome
    };
    let started = [
        "sudo --stdin --prompt=[sudo] password (system-manager): ",
        " --validate",
        "pacman -Qu",
        "pgrep -x makepkg",
    ];
    let sync = |packages: &str| {
        format!(
            "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- {packages}"
        )
    };
    let archive = |name: &str| format!("{dir}/aur/build/{name}/{name}-1-1-any.pkg.tar.zst\n");
    let listed = ["makepkg --packagelist", "auth sudo"];
    let made = ["makepkg --syncdeps", "auth sudo"];
    let checked_out = [
        format!("git reset --quiet --hard {shown}"),
        "git read-tree --empty".to_string(),
        "git hash-object -t tree /dev/null".to_string(),
        format!(
            "git --attr-source={EMPTY_TREE} -c core.attributesFile=/dev/null reset --quiet --hard"
        ),
    ];

    // Without a review the helper builds what it loaded, as this user's git settings wrote it.
    let latest = install(&["aur", "foo"]);
    assert_eq!(latest.code, Some(0), "{}", latest.err);
    assert_eq!(latest.out, format!("{}unseen\r\n", archive("foo")));
    assert_eq!(latest.calls[5..], [&listed[..], &made].concat());
    assert_eq!(latest.calls[..4], started);
    assert_eq!(latest.calls[4], "paru --skipreview -S -- aur/foo");

    let pinned = install(&["--pin", "foo", &shown, "", "aur", "foo"]);
    assert_eq!(pinned.code, Some(0), "{}", pinned.err);
    assert_eq!(pinned.out, format!("{}# $Format:evil$\n", archive("foo")));
    assert_eq!(pinned.calls[..4], started);
    assert_eq!(pinned.calls[4], sync("aur/foo"));
    assert_eq!(pinned.calls[5..9], checked_out);
    let rest = [&listed[..], &listed, &["archive gone"], &made].concat();
    assert_eq!(pinned.calls[9..], rest);
    assert_eq!(sandbox.tree(), []);

    // What only the edit needs is loaded, and what makepkg prints then is no part of the answer.
    let edited = install(&["--pin", "foo", &shown, &mine, "aur", "foo"]);
    assert_eq!(edited.code, Some(0), "{}", edited.err);
    assert_eq!(edited.out, format!("{}mine\n", archive("foo")));
    assert_eq!(
        edited.calls[9..11],
        [
            "makepkg --force --syncdeps --verifysource --noconfirm",
            "auth sudo"
        ]
    );
    assert_eq!(edited.calls[11..], rest);
    assert_eq!(edited.calls[..9], pinned.calls[..9]);
    assert!(edited.err.contains("mine\n"), "{}", edited.err);

    // A package beside the reviewed one is refused, and the operation says so.
    let beside = install(&["--pin", "foo", &shown, "", "aur", "foo", "bar"]);
    assert_eq!(beside.code, Some(15));
    assert_eq!(beside.out, format!("{}# $Format:evil$\n", archive("foo")));
    assert!(
        beside.err.ends_with("bar: not reviewed\n"),
        "{}",
        beside.err
    );
    assert_eq!(beside.calls[9..], rest);
    assert_eq!(beside.calls[..4], started);
    assert_eq!(beside.calls[4], sync("aur/foo aur/bar"));
    assert_eq!(beside.calls[5..9], checked_out);
    assert_eq!(sandbox.tree(), []);
}

#[test]
fn nothing_of_the_aur_is_built_without_a_review_unless_told() {
    let sandbox = Sandbox::new("packages-unreviewed");
    up_to_date(&sandbox, "exit 1");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("paru", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let pin = ["--pin", "foo", commit, ""];
    let wanted = [("aur", "paru"), ("unreviewed", "off")];
    let built = |ran: &Outcome| ran.calls.iter().any(|call| call.starts_with("paru --"));
    let builds: [(&str, &[&str], i32); 3] = [
        ("packages install", &["aur", "foo"], 15),
        ("packages change", &["aur:foo"], 15),
        ("upgrade run", &[], 16),
    ];
    for (op, args, code) in builds {
        let refused = sandbox.op_of(op, args, &wanted);
        assert_eq!(refused.code, Some(code), "{op} {args:?} {refused:?}");
        assert!(!built(&refused), "{op} {args:?}: {:?}", refused.calls);
        let reviewed = sandbox.op_of(op, &[&pin, args].concat(), &wanted);
        assert!(built(&reviewed), "{op} {args:?}: {:?}", reviewed.calls);
        let unasked = sandbox.op_of(op, args, &wanted[..1]);
        assert!(built(&unasked), "{op} {args:?}: {:?}", unasked.calls);
    }
    // The review of another package is none of this one.
    for args in [&["paru"][..], &[&pin[..], &["paru"]].concat()] {
        let helper = sandbox.op_of("features install", args, &wanted);
        assert_eq!(helper.code, Some(12), "{:?}", helper.calls);
        assert!(!helper.calls.iter().any(|call| call.contains("base-devel")));
    }
    // Only the repositories, as where nothing of the AUR was reviewed.
    let without = sandbox.op_of("upgrade run", &["--reviewed"], &wanted);
    assert!(without.calls.iter().any(|call| call == "sudo pacman -Syu"));
    assert_eq!((without.code, built(&without)), (Some(0), false));
}

#[test]
fn a_pin_names_a_package_and_a_whole_commit() {
    let sandbox = Sandbox::new("packages-pin-names");
    sandbox.stand_in("sudo", "exit 0");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let remove = |base: &str, commit: &str| {
        let args = ["--pin", base, commit, "", "foo"];
        sandbox.op_of("packages remove", &args, &[])
    };
    let past = format!("{commit}\n");
    for (base, commit) in [
        ("../foo", commit),
        ("..", commit),
        ("-foo", commit),
        ("foo/bar", commit),
        ("foo", "--hard"),
        ("foo", "HEAD"),
        ("foo", &commit[1..]),
        ("foo", &past),
    ] {
        let refused = remove(base, commit);
        assert_eq!(
            (refused.code, &*refused.calls),
            (Some(2), &[][..]),
            "{base} {commit}"
        );
    }
    let taken = remove("foo@2.0_a+b-c", commit);
    assert_eq!(
        (taken.code, taken.calls.len()),
        (Some(0), 1),
        "{}",
        taken.err
    );
}
