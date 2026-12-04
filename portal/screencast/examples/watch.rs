//! Watches a stream as a program that draws the pointer itself would
//! take it, and says what each buffer carries: whether a picture, which
//! parts of it changed, and where the pointer is and whether its picture
//! came along. For trying oriel-screencast by hand:
//!
//! `cargo run --example watch -- SERIAL [BUFFERS]`
//!
//! SERIAL is the node's `object.serial`, as `pw-dump` says it.

use std::cell::Cell;
use std::rc::Rc;

use pipewire as pw;
use pw::spa;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, Value};
use pw::spa::sys;
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Id, SpaTypes};

fn bytes(object: Object) -> Vec<u8> {
    let out = std::io::Cursor::new(Vec::new());
    PodSerializer::serialize(out, &Value::Object(object))
        .unwrap()
        .0
        .into_inner()
}

/// A kind of metadata asked for, of a size between two.
fn meta(kind: u32, min: i32, max: i32) -> Vec<u8> {
    bytes(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
            Property::new(
                sys::SPA_PARAM_META_size,
                Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: max,
                        min,
                        max,
                    },
                ))),
            ),
        ],
    })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let serial = args.next().expect("the node's object.serial");
    let most: u32 = args.next().map_or(30, |n| n.parse().unwrap());
    pw::init();
    let main = pw::main_loop::MainLoopRc::new(None).unwrap();
    let context = pw::context::ContextRc::new(&main, None).unwrap();
    let core = context.connect_rc(None).unwrap();
    let stream = pw::stream::StreamRc::new(
        core,
        "watch",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            "target.object" => serial,
        },
    )
    .unwrap();
    let seen = Rc::new(Cell::new(0u32));
    let (quit, counted) = (main.clone(), seen.clone());
    let _listener = stream
        .add_local_listener::<()>()
        .param_changed(|stream, _, id, format| {
            if id != spa::param::ParamType::Format.as_raw() || format.is_none() {
                return;
            }
            let region = size_of::<sys::spa_meta_region>() as i32;
            let cursor =
                (size_of::<sys::spa_meta_cursor>() + size_of::<sys::spa_meta_bitmap>()) as i32;
            let header = size_of::<sys::spa_meta_header>() as i32;
            let params = [
                meta(sys::SPA_META_Header, header, header),
                meta(sys::SPA_META_VideoDamage, region, region * 16),
                meta(sys::SPA_META_Cursor, cursor + 4, cursor + 512 * 512 * 4),
            ];
            let mut pods: Vec<&Pod> = params.iter().map(|b| Pod::from_bytes(b).unwrap()).collect();
            stream.update_params(&mut pods).unwrap();
        })
        .process(move |stream, _| {
            let raw = unsafe { stream.dequeue_raw_buffer() };
            if raw.is_null() {
                return;
            }
            let buffer = unsafe { &*(*raw).buffer };
            let datas =
                unsafe { std::slice::from_raw_parts(buffer.datas, buffer.n_datas as usize) };
            let size = unsafe { (*datas[0].chunk).size };
            let metas =
                unsafe { std::slice::from_raw_parts(buffer.metas, buffer.n_metas as usize) };
            let mut line = format!(
                "{:>3} {}",
                counted.get(),
                if size == 0 {
                    "pointer only"
                } else {
                    "picture     "
                }
            );
            for meta in metas {
                match meta.type_ {
                    sys::SPA_META_Header => {
                        let header = unsafe { &*meta.data.cast::<sys::spa_meta_header>() };
                        line += &format!(" seq {}", header.seq);
                    }
                    sys::SPA_META_VideoDamage => {
                        let room = meta.size as usize / size_of::<sys::spa_meta_region>();
                        let regions = unsafe {
                            std::slice::from_raw_parts(
                                meta.data.cast::<sys::spa_meta_region>(),
                                room,
                            )
                        };
                        let parts: Vec<String> = regions
                            .iter()
                            .take_while(|region| {
                                region.region.size.width != 0 && region.region.size.height != 0
                            })
                            .map(|r| {
                                let (p, s) = (r.region.position, r.region.size);
                                format!("{}x{}+{}+{}", s.width, s.height, p.x, p.y)
                            })
                            .collect();
                        line += &format!(" damage [{}]", parts.join(" "));
                    }
                    sys::SPA_META_Cursor => {
                        let cursor = unsafe { &*meta.data.cast::<sys::spa_meta_cursor>() };
                        if cursor.id == 0 {
                            line += " pointer none";
                            continue;
                        }
                        line += &format!(
                            " pointer at {},{} hotspot {},{}",
                            cursor.position.x,
                            cursor.position.y,
                            cursor.hotspot.x,
                            cursor.hotspot.y
                        );
                        if cursor.bitmap_offset as usize >= size_of::<sys::spa_meta_cursor>() {
                            let bitmap = unsafe {
                                &*meta
                                    .data
                                    .cast::<u8>()
                                    .add(cursor.bitmap_offset as usize)
                                    .cast::<sys::spa_meta_bitmap>()
                            };
                            line +=
                                &format!(" picture {}x{}", bitmap.size.width, bitmap.size.height);
                        }
                    }
                    _ => {}
                }
            }
            println!("{line}");
            unsafe { stream.queue_raw_buffer(raw) };
            counted.set(counted.get() + 1);
            if counted.get() >= most {
                quit.quit();
            }
        })
        .register()
        .unwrap();
    let format = bytes(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: vec![
            Property::new(
                spa::param::format::FormatProperties::MediaType.as_raw(),
                Value::Id(Id(spa::param::format::MediaType::Video.as_raw())),
            ),
            Property::new(
                spa::param::format::FormatProperties::MediaSubtype.as_raw(),
                Value::Id(Id(spa::param::format::MediaSubtype::Raw.as_raw())),
            ),
            Property::new(
                spa::param::format::FormatProperties::VideoFormat.as_raw(),
                Value::Id(Id(spa::param::video::VideoFormat::BGRx.as_raw())),
            ),
        ],
    });
    let mut pods = [Pod::from_bytes(&format).unwrap()];
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut pods,
        )
        .unwrap();
    main.run();
    eprintln!("{} buffers", seen.get());
}
