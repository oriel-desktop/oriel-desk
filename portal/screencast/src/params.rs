//! What is said to PipeWire of the pictures: the formats they can be had
//! in, and the buffers they come in once one is chosen.
//!
//! There are two ways for a picture to go. On the GPU (a dmabuf), laid
//! out as the compositor can draw and the program can read, which costs
//! nothing to pass on; the program says which layouts (modifiers) it
//! reads among those offered, and one of them is taken here by making a
//! buffer with it. Or in shared memory (a memfd), for programs that
//! cannot read from the GPU, which the compositor copies into from it.
//! The first is offered first.

use pipewire::spa;
use spa::param::ParamType;
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::video::VideoFormat;
use spa::pod::serialize::PodSerializer;
use spa::pod::{ChoiceValue, Object, Property, PropertyFlags, Value};
use spa::sys;
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};

/// How many pictures a second there may be at most, unless the program
/// asks for fewer.
pub const MOST_A_SECOND: u32 = 60;

/// How the pictures are passed on, once agreed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    /// On the GPU, laid out as the modifier says, in so many planes.
    Gpu { modifier: u64, planes: u32 },
    /// In shared memory.
    Memory,
}

/// A buffer in shared memory: one row after another, each this long.
pub fn stride(width: u32) -> u32 {
    width * 4
}

fn serialize(object: Object) -> Vec<u8> {
    let out = std::io::Cursor::new(Vec::new());
    let (out, _) = PodSerializer::serialize(out, &Value::Object(object))
        .expect("a pod can be written into memory");
    out.into_inner()
}

fn property(key: u32, value: Value) -> Property {
    Property::new(key, value)
}

/// Where a choice of modifiers stands.
pub enum Modifiers<'a> {
    /// None: shared memory.
    None,
    /// For the program to choose among, and so to be fixed here after.
    Offered(&'a [u64]),
    /// The one chosen.
    Fixed(u64),
}

/// A format pictures can be had in, of the given size.
pub fn format((width, height): (u32, u32), modifiers: Modifiers) -> Vec<u8> {
    let mut properties = vec![
        property(
            FormatProperties::MediaType.as_raw(),
            Value::Id(Id(MediaType::Video.as_raw())),
        ),
        property(
            FormatProperties::MediaSubtype.as_raw(),
            Value::Id(Id(MediaSubtype::Raw.as_raw())),
        ),
        property(
            FormatProperties::VideoFormat.as_raw(),
            Value::Id(Id(VideoFormat::BGRx.as_raw())),
        ),
    ];
    let modifier = match modifiers {
        Modifiers::None => None,
        Modifiers::Offered(offered) => Some(Property {
            key: FormatProperties::VideoModifier.as_raw(),
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum {
                    default: offered[0] as i64,
                    alternatives: offered.iter().map(|&modifier| modifier as i64).collect(),
                },
            ))),
        }),
        Modifiers::Fixed(modifier) => Some(Property {
            key: FormatProperties::VideoModifier.as_raw(),
            flags: PropertyFlags::MANDATORY,
            value: Value::Long(modifier as i64),
        }),
    };
    properties.extend(modifier);
    properties.extend([
        property(
            FormatProperties::VideoSize.as_raw(),
            Value::Rectangle(Rectangle { width, height }),
        ),
        // Pictures come when the screen changes, not at a rate.
        property(
            FormatProperties::VideoFramerate.as_raw(),
            Value::Fraction(Fraction { num: 0, denom: 1 }),
        ),
        property(
            FormatProperties::VideoMaxFramerate.as_raw(),
            Value::Choice(ChoiceValue::Fraction(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range {
                    default: Fraction {
                        num: MOST_A_SECOND,
                        denom: 1,
                    },
                    min: Fraction { num: 1, denom: 1 },
                    max: Fraction {
                        num: MOST_A_SECOND,
                        denom: 1,
                    },
                },
            ))),
        ),
    ]);
    serialize(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties,
    })
}

/// The buffers pictures come in, the way agreed, and what each says
/// besides its picture: when the picture was shown (a header), which
/// parts of it changed, and, when the pointer is followed apart, where it
/// is and what it looks like.
pub fn buffers((width, height): (u32, u32), way: Way, pointer: bool) -> Vec<Vec<u8>> {
    let int = |key, value| property(key, Value::Int(value));
    let mut properties = vec![property(
        sys::SPA_PARAM_BUFFERS_buffers,
        Value::Choice(ChoiceValue::Int(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range {
                default: 4,
                min: 2,
                max: 8,
            },
        ))),
    )];
    let data = match way {
        Way::Gpu { planes, .. } => {
            properties.push(int(sys::SPA_PARAM_BUFFERS_blocks, planes as i32));
            sys::SPA_DATA_DmaBuf
        }
        Way::Memory => {
            let stride = stride(width);
            properties.extend([
                int(sys::SPA_PARAM_BUFFERS_blocks, 1),
                int(sys::SPA_PARAM_BUFFERS_size, (stride * height) as i32),
                int(sys::SPA_PARAM_BUFFERS_stride, stride as i32),
            ]);
            sys::SPA_DATA_MemFd
        }
    };
    properties.push(property(
        sys::SPA_PARAM_BUFFERS_dataType,
        Value::Choice(ChoiceValue::Int(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Flags {
                default: 1 << data,
                flags: vec![],
            },
        ))),
    ));
    let buffers = serialize(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties,
    });
    let header = meta(
        sys::SPA_META_Header,
        Value::Int(size_of::<sys::spa_meta_header>() as i32),
    );
    let region = size_of::<sys::spa_meta_region>() as i32;
    let damage = meta(
        sys::SPA_META_VideoDamage,
        between(region * DAMAGE as i32, region, region * DAMAGE as i32),
    );
    let mut params = vec![buffers, header, damage];
    if pointer {
        let size = |side| crate::meta::pointer_size(side, side) as i32;
        params.push(meta(
            sys::SPA_META_Cursor,
            between(size(64), size(1), size(POINTER)),
        ));
    }
    params
}

/// How many parts of a picture that changed are told of at most; more
/// are told as one that holds them all.
pub const DAMAGE: usize = 16;

/// How big the pointer's picture may be at most, on each side.
pub const POINTER: u32 = 512;

/// What each buffer has of one kind of metadata, and how big it is.
fn meta(kind: u32, size: Value) -> Vec<u8> {
    serialize(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            property(sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
            property(sys::SPA_PARAM_META_size, size),
        ],
    })
}

/// A size between two, this one rather than others.
fn between(default: i32, min: i32, max: i32) -> Value {
    Value::Choice(ChoiceValue::Int(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range { default, min, max },
    )))
}

/// What a format the program chose says of modifiers: none (shared
/// memory), the one chosen, or those it can read, for one to be fixed.
pub fn chosen_modifiers(format: &[u8]) -> Result<Chosen, String> {
    use spa::pod::deserialize::PodDeserializer;
    let (_, value) = PodDeserializer::deserialize_any_from(format)
        .map_err(|_| "PipeWire chose a format that cannot be read".to_owned())?;
    let Value::Object(object) = value else {
        return Err("PipeWire chose a format that is not one".to_owned());
    };
    let modifier = object
        .properties
        .iter()
        .find(|property| property.key == FormatProperties::VideoModifier.as_raw());
    let Some(modifier) = modifier else {
        return Ok(Chosen::None);
    };
    match &modifier.value {
        Value::Long(modifier) => Ok(Chosen::One(*modifier as u64)),
        Value::Choice(ChoiceValue::Long(Choice(_, choice))) => {
            let all = match choice {
                ChoiceEnum::None(one) => vec![*one],
                ChoiceEnum::Enum { alternatives, .. } => alternatives.clone(),
                _ => return Err("PipeWire chose modifiers that are no list".to_owned()),
            };
            let all: Vec<u64> = all.into_iter().map(|modifier| modifier as u64).collect();
            match modifier.flags.contains(PropertyFlags::DONT_FIXATE) {
                true => Ok(Chosen::Some(all)),
                false => Ok(Chosen::One(all[0])),
            }
        }
        _ => Err("PipeWire chose a modifier that is not a number".to_owned()),
    }
}

pub enum Chosen {
    None,
    One(u64),
    Some(Vec<u64>),
}
