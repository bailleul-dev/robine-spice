//! Read each schematic given on the command line, write it back, and say
//! whether the result is the same file.
use robine_spice_schematic::Schematic;

fn main() {
    let mut different = 0;
    for path in std::env::args().skip(1) {
        let original = std::fs::read_to_string(&path).unwrap();
        match Schematic::parse(&original) {
            Ok(schematic) if schematic.to_xml() == original => {}
            Ok(_) => {
                different += 1;
                println!("differs: {path}");
            }
            Err(e) => {
                different += 1;
                println!("unreadable: {path}: {e}");
            }
        }
    }
    println!("{different} file(s) not written back identically");
    std::process::exit(i32::from(different > 0));
}
