use super::*;
use weft_abi::{Place, data::bytes_of, through};

fn link(through: u32) -> Vec<u8> {
    bytes_of(&SurfaceLink {
        target: Place { position: [8.5, 5.5, 8.5], frame: 0, dimension: weft_abi::fnv(b"example:moon") },
        rotation: [0., 0., 0., 1.],
        through,
        reserved: 0,
    })
}

#[test]
fn a_cleared_flag_closes_the_link_to_that_reader_alone() {
    let all = [through::BODIES, through::INTERACTION, through::LIGHT, through::SENSOR];
    for closed in all {
        let bytes = link(through::ALL & !closed);
        for reader in all {
            assert_eq!(linked(&bytes, reader).is_some(), reader != closed, "reader {reader} of a link without {closed}");
        }
    }
    for reader in all {
        assert!(linked(&link(reader), reader).is_some(), "a link that lets only {reader} through");
        assert!(linked(&bytes_of(&SurfaceLink::default()), reader).is_none(), "a zeroed component links nothing");
    }
}
