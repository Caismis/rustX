#[cfg(test)]
mod redirect_witness {
    use super::{BashReadonlyClass, analyze_bash_readonly};

    #[test]
    fn socket_paths() {
        let mut admitted = Vec::new();
        for command in [
            "cat README.md",
            "echo hi > file",
            "cat /dev/tcp/127.0.0.1/80",
            "head /dev/udp/127.0.0.1/53",
            "cat < /dev/tcp/127.0.0.1/80",
        ] {
            let readonly = matches!(
                analyze_bash_readonly(command).class,
                BashReadonlyClass::Readonly
            );
            println!("REDIRECT command={command:?} readonly={readonly}");
            if readonly && command != "cat README.md" {
                admitted.push(command);
            }
        }
        assert!(admitted.is_empty(), "socket paths admitted: {admitted:?}");
    }
}
