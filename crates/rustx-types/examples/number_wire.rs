use rustx_types::events::interaction::{ExactInteger, FiniteNumber};
use std::io::{self, BufRead};

fn main() -> io::Result<()> {
    for line in io::stdin().lock().lines() {
        let line = line?;
        let (bits, integer) = line.split_once(' ').unwrap();
        let value = f64::from_bits(u64::from_str_radix(bits, 16).unwrap());
        let number = FiniteNumber::try_new(value).unwrap();
        let decoded = FiniteNumber::from_wire(bits)
            .map(FiniteNumber::to_wire)
            .ok();
        let exact = ExactInteger::parse(integer).map(|n| n.to_string()).ok();
        println!(
            "{}",
            serde_json::json!([number, number.to_string(), decoded, exact])
        );
    }
    Ok(())
}
