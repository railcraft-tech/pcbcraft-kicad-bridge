//! Texts and lines beside the copper as KiCad's messages, and texts that look
//! different.

use anyhow::{ensure, Context, Result};
use protobuf::well_known_types::any::Any;
use protobuf::MessageField;

use crate::copper::{id_of, layer_of, vector};
use crate::messages::base_types::graphic_shape::Geometry;
use crate::messages::base_types::{Angle, Distance, GraphicSegmentAttributes};
use crate::messages::board_types::{BoardGraphicShape, BoardText, Field, FootprintInstance};
use crate::messages::enums::{HorizontalAlignment, StrokeLineStyle, VerticalAlignment};
use crate::wire::{Align, Look, Print, PrintForm};

/// A new item with the id of `print`.
pub(crate) fn item_of(print: &Print) -> Result<Any> {
    let id = Some(id_of(&print.id)).into();
    let layer = layer_of(&print.layer)?.into();
    let item = match &print.form {
        PrintForm::Text {
            words,
            at,
            rotation,
            height,
            width,
            stroke,
            align,
            mirrored,
        } => {
            let mut item = BoardText::new();
            (item.id, item.layer) = (id, layer);
            let text = item.text.mut_or_insert_default();
            text.text.clone_from(words);
            text.position = Some(vector(*at)).into();
            let look = text.attributes.mut_or_insert_default();
            look.angle = degrees(*rotation);
            look.size = Some(vector([*width, *height])).into();
            look.stroke_width = stroke.map(length).into();
            look.horizontal_alignment = match align {
                Align::Left => HorizontalAlignment::HA_LEFT,
                Align::Center => HorizontalAlignment::HA_CENTER,
                Align::Right => HorizontalAlignment::HA_RIGHT,
            }
            .into();
            look.vertical_alignment = VerticalAlignment::VA_CENTER.into();
            look.mirrored = *mirrored;
            // KiCad has these for every text that a person draws. Before
            // 10.0.7 a spacing that is left out is none.
            (look.multiline, look.line_spacing) = (true, Some(1.0));
            Any::pack(&item)
        }
        PrintForm::Line { width, ends } => {
            let mut item = BoardGraphicShape::new();
            (item.id, item.layer) = (id, layer);
            let mut line = GraphicSegmentAttributes::new();
            [line.start, line.end] = ends.map(|end| Some(vector(end)).into());
            let shape = item.shape.mut_or_insert_default();
            shape.geometry = Some(Geometry::Segment(line));
            let pen = shape.attributes.mut_or_insert_default();
            let pen = pen.stroke.mut_or_insert_default();
            pen.width = Some(length(*width)).into();
            pen.style = StrokeLineStyle::SLS_SOLID.into();
            Any::pack(&item)
        }
    };
    Ok(item?)
}

/// The item with another look of its text, when it is the text that `look` is
/// about or the footprint that has it.
pub(crate) fn restyled(item: &Any, look: &Look) -> Result<Option<Any>> {
    if let Some(mut text) = item.unpack::<BoardText>()? {
        if text.id.value != look.id {
            return Ok(None);
        }
        restyle(&mut text, look)?;
        return Ok(Some(Any::pack(&text)?));
    }
    let Some(mut part) = item.unpack::<FootprintInstance>()? else {
        return Ok(None);
    };
    let fields = [
        &mut part.reference_field,
        &mut part.value_field,
        &mut part.datasheet_field,
        &mut part.description_field,
    ];
    let fields = fields.into_iter().filter_map(MessageField::as_mut);
    let own = |field: &&mut Field| field.text.id.value == look.id;
    let mut own = fields.filter(own).collect::<Vec<_>>();
    if let Some(field) = own.pop() {
        restyle_field(field, look)?;
        return Ok(Some(Any::pack(&part)?));
    }
    for inner in &mut part.definition.mut_or_insert_default().items {
        let new = match inner.unpack::<Field>()? {
            Some(mut field) if field.text.id.value == look.id => {
                restyle_field(&mut field, look)?;
                Some(Any::pack(&field)?)
            }
            Some(_) => None,
            None if inner.is::<BoardText>() => restyled(inner, look)?,
            None => None,
        };
        if let Some(new) = new {
            *inner = new;
            return Ok(Some(Any::pack(&part)?));
        }
    }
    Ok(None)
}

fn restyle_field(field: &mut Field, look: &Look) -> Result<()> {
    field.visible = look.hidden.map_or(field.visible, |hidden| !hidden);
    let look = Look {
        hidden: None,
        ..look.clone()
    };
    restyle(field.text.mut_or_insert_default(), &look)
}

fn restyle(text: &mut BoardText, look: &Look) -> Result<()> {
    ensure!(
        look.hidden != Some(true),
        "KiCad's API hides only the fields of a footprint"
    );
    let text = text.text.mut_or_insert_default();
    if let Some(at) = look.at {
        text.position = Some(vector(at)).into();
    }
    let own = text.attributes.mut_or_insert_default();
    if let Some(rotation) = look.rotation {
        own.angle = degrees(rotation);
    }
    if let Some(height) = look.height {
        let size = own
            .size
            .as_mut()
            .context("KiCad sent a text without a size")?;
        // The letters keep their form.
        let ratio = match size.y_nm {
            0 => 1.0,
            old => size.x_nm as f64 / old as f64,
        };
        *size = vector([(height as f64 * ratio).round() as i64, height]);
    }
    if let Some(stroke) = look.stroke {
        own.stroke_width = Some(length(stroke)).into();
    }
    Ok(())
}

fn degrees(angle: f64) -> MessageField<Angle> {
    let mut message = Angle::new();
    message.value_degrees = angle;
    Some(message).into()
}

fn length(nm: i64) -> Distance {
    let mut message = Distance::new();
    message.value_nm = nm;
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::base_types::TextAttributes;

    fn words() -> Print {
        Print {
            id: "t".into(),
            layer: "B.SilkS".into(),
            form: PrintForm::Text {
                words: "USB".into(),
                at: [1, -2],
                rotation: 90.0,
                height: 1_000_000,
                width: 800_000,
                stroke: None,
                align: Align::Left,
                mirrored: true,
            },
        }
    }

    fn look(id: &str) -> Look {
        Look {
            id: id.into(),
            at: None,
            rotation: None,
            height: None,
            stroke: None,
            hidden: None,
        }
    }

    fn attributes(text: &BoardText) -> &TextAttributes {
        &text.text.attributes
    }

    #[test]
    fn a_new_text_and_a_new_line_have_what_they_were_given() {
        let text: BoardText = item_of(&words()).unwrap().unpack().unwrap().unwrap();
        assert_eq!((&*text.id.value, &*text.text.text), ("t", "USB"));
        assert_eq!(text.text.position, Some(vector([1, -2])).into());
        let look = attributes(&text);
        assert_eq!(look.angle.value_degrees, 90.0);
        assert_eq!(look.size, Some(vector([800_000, 1_000_000])).into());
        assert!(look.stroke_width.is_none(), "KiCad works it out");
        assert!(look.mirrored);

        let line = Print {
            id: "l".into(),
            layer: "User.1".into(),
            form: PrintForm::Line {
                width: 120_000,
                ends: [[0, 0], [5, 6]],
            },
        };
        let line: BoardGraphicShape = item_of(&line).unwrap().unpack().unwrap().unwrap();
        assert_eq!(line.shape.attributes.stroke.width.value_nm, 120_000);
        let Some(Geometry::Segment(ends)) = &line.shape.geometry else {
            panic!("a line is a segment");
        };
        assert_eq!(ends.end, Some(vector([5, 6])).into());

        let nowhere = Print {
            layer: "F.Silk".into(),
            ..words()
        };
        let err = item_of(&nowhere).unwrap_err().to_string();
        assert!(err.contains("F.Silk"), "{err}");
    }

    #[test]
    fn a_text_changes_only_in_what_was_named() {
        let item = item_of(&words()).unwrap();
        assert_eq!(restyled(&item, &look("other")).unwrap(), None);
        assert_eq!(restyled(&item, &look("t")).unwrap().unwrap(), item);
        let change = Look {
            height: Some(500_000),
            stroke: Some(100_000),
            ..look("t")
        };
        let text = restyled(&item, &change).unwrap().unwrap();
        let text: BoardText = text.unpack().unwrap().unwrap();
        let own = attributes(&text);
        assert_eq!(own.size, Some(vector([400_000, 500_000])).into());
        assert_eq!(own.stroke_width.value_nm, 100_000);
        assert_eq!(own.angle.value_degrees, 90.0);
        assert_eq!(text.text.position, Some(vector([1, -2])).into());
        let hide = Look {
            hidden: Some(true),
            ..look("t")
        };
        assert!(restyled(&item, &hide).is_err());
    }

    #[test]
    fn the_texts_of_a_footprint_change_inside_it() {
        let text = |id: &str| {
            let print = Print {
                id: id.into(),
                ..words()
            };
            item_of(&print).unwrap()
        };
        let field = |id: &str| {
            let mut field = Field::new();
            field.visible = true;
            field.text = Some(text(id).unpack().unwrap().unwrap()).into();
            field
        };
        let mut part = FootprintInstance::new();
        part.value_field = Some(field("value")).into();
        let inside = [Any::pack(&field("own")).unwrap(), text("plain")];
        part.definition.mut_or_insert_default().items = inside.to_vec();
        let part = Any::pack(&part).unwrap();
        let changed = |id: &str, hidden: Option<bool>| {
            let look = Look {
                at: Some([7, 8]),
                hidden,
                ..look(id)
            };
            let new = restyled(&part, &look)?;
            Ok::<_, anyhow::Error>(new.map(|new| new.unpack::<FootprintInstance>()))
        };
        let there = Some(vector([7, 8])).into();

        let value = changed("value", Some(true)).unwrap().unwrap();
        let value = value.unwrap().unwrap();
        assert_eq!(value.value_field.text.text.position, there);
        assert!(!value.value_field.visible);
        assert_eq!(value.definition.items, inside);

        let own = changed("own", None).unwrap().unwrap().unwrap().unwrap();
        let own: Field = own.definition.items[0].unpack().unwrap().unwrap();
        assert_eq!(own.text.text.position, there);
        assert!(own.visible);

        let plain = changed("plain", None).unwrap().unwrap().unwrap().unwrap();
        let plain: BoardText = plain.definition.items[1].unpack().unwrap().unwrap();
        assert_eq!(plain.text.position, there);
        assert!(changed("plain", Some(true)).is_err());
        assert!(changed("nobody", None).unwrap().is_none());
    }
}
