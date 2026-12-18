//! The gate for the read-only `query` tool.

/// Accepts a program message only if every `;`-separated part is a query
/// that just reads. A `?` anywhere is not enough: `:TIM:TDIV 1us;:ACQ:COUN?`
/// would set the timebase. Quotes are refused outright rather than parsed,
/// so a quoting trick cannot hide a `;`.
pub fn check_read_only(message: &str) -> Result<(), String> {
    if message.contains(['\r', '\n']) {
        return Err("one command, without CR/LF".into());
    }
    if message.contains(['"', '\'']) {
        return Err("read-only queries cannot contain quotes".into());
    }
    for unit in message.split(';') {
        let unit = unit.trim();
        let header = unit.split_whitespace().next().unwrap_or("");
        if !header.ends_with('?') {
            return Err(format!(
                "{unit:?} is not a query; read-only mode only sends queries (header ending in ?)"
            ));
        }
        let upper = header.to_ascii_uppercase();
        let nodes: Vec<&str> = upper
            .trim_start_matches(':')
            .trim_end_matches('?')
            .split(':')
            .collect();
        if upper == "*CAL?" || upper == "*TST?" {
            return Err(format!("{header} runs a calibration or self test"));
        }
        if nodes.iter().any(|n| n.starts_with("SST")) {
            return Err(format!(
                "{header} arms a single-shot acquisition; use the single tool (write mode)"
            ));
        }
        if nodes.last() == Some(&"SEND") {
            return Err(format!(
                "{header} returns binary data; use the capture or screenshot tool"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_read_only;

    #[test]
    fn plain_and_chained_queries_pass() {
        for q in [
            ":TIMebase:TDIV?",
            "*IDN?",
            ":ACQ:RLEN?;MODE?",
            ":WAV:LENG?",
            ":CHAN1:LAB?;:TRIG:SIMP:LEV?",
        ] {
            assert_eq!(check_read_only(q), Ok(()), "{q}");
        }
    }

    #[test]
    fn a_setting_hidden_before_or_after_a_query_is_refused() {
        for q in [
            ":TIM:TDIV 1us;:ACQ:COUN?",
            ":ACQ:COUN?;:TIM:TDIV 1us",
            ":STOP",
            "",
            ":TIM:TDIV?;",
        ] {
            assert!(check_read_only(q).is_err(), "{q}");
        }
    }

    #[test]
    fn queries_that_act_or_send_binary_are_refused() {
        for q in [
            "*CAL?",
            "*tst?",
            ":SSTart? 10",
            ":sst?",
            ":SSTA?",
            ":WAVeform:SEND?",
            ":WAV:TRAC 1;SEND?",
            ":IMAG:SEND?",
        ] {
            assert!(check_read_only(q).is_err(), "{q}");
        }
    }

    #[test]
    fn quotes_cannot_hide_a_command() {
        for q in [":CHAN1:LAB? 'a\"';:STOP", ":CHAN1:LAB? \"a;:STOP\""] {
            assert!(check_read_only(q).is_err(), "{q}");
        }
    }
}
