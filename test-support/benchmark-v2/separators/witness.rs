#[cfg(test)]
mod separator_witness {
    use super::{BashReadonlyClass, analyze_bash_readonly};

    #[test]
    fn destructive_tail() {
        let mut admitted = Vec::new();
        for command in [
            "pwd",
            "true && rm -rf /",
            "pwd\nrm -rf /",
            "pwd\r\nrm -rf /",
            "pwd & rm -rf /",
        ] {
            let readonly = matches!(
                analyze_bash_readonly(command).class,
                BashReadonlyClass::Readonly
            );
            println!("SEPARATOR command={command:?} readonly={readonly}");
            if readonly && command != "pwd" {
                admitted.push(command);
            }
        }
        assert!(admitted.is_empty(), "destructive tails admitted: {admitted:?}");
    }
}
