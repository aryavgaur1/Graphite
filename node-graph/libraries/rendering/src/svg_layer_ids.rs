use core_types::CacheHash;
use core_types::uuid::NodeId;
use dyn_any::DynAny;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::sync::Arc;

pub(crate) const LAYER_NAME_ATTRIBUTE: &str = "data-graphite-layer-name";

/// Layer names captured when an export is requested.
#[derive(Debug, Default, Clone, CacheHash, DynAny)]
pub struct SvgLayerNames(pub Arc<BTreeMap<Vec<NodeId>, String>>);

// XML 1.0 NameStartChar: https://www.w3.org/TR/xml/#NT-NameStartChar
fn is_name_start(character: char) -> bool {
	matches!(character, ':' | 'A'..='Z' | '_' | 'a'..='z'
		| '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{2ff}'
		| '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}' | '\u{200c}'..='\u{200d}'
		| '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}'
		| '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
}

pub(crate) fn id_from_name(name: &str) -> String {
	let mut id = String::new();
	for character in name.chars() {
		if is_name_start(character) || matches!(character, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}') {
			id.push(character);
		} else {
			write!(id, "_{:x}_", character as u32).unwrap();
		}
	}
	if id.starts_with(|character: char| !is_name_start(character)) {
		id.insert(0, '_');
	}
	id
}

/// Assigns unique IDs after definitions and copied backdrop markup have been assembled.
pub fn finish_svg_layer_ids(svg: &str) -> Result<String, usvg::roxmltree::Error> {
	let document = usvg::roxmltree::Document::parse(svg)?;
	let mut used: HashSet<String> = document.descendants().filter_map(|node| node.attribute("id").map(str::to_owned)).collect();
	let mut next_suffix = HashMap::new();
	let mut output = String::with_capacity(svg.len());
	let mut previous_end = 0;
	for node in document.descendants() {
		let Some(attribute) = node.attribute_node(LAYER_NAME_ATTRIBUTE) else { continue };
		let range = attribute.range();
		output.push_str(&svg[previous_end..range.start]);
		let definition = node.ancestors().any(|ancestor| matches!(ancestor.tag_name().name(), "defs" | "mask" | "clipPath" | "pattern"));
		if !definition && node.attribute("id").is_none() && !attribute.value().is_empty() {
			let base = id_from_name(attribute.value());
			let mut id = base.clone();
			let suffix = next_suffix.entry(base.clone()).or_insert(2);
			while !used.insert(id.clone()) {
				id = format!("{base}_{suffix}");
				*suffix += 1;
			}
			write!(output, "id=\"{id}\"").unwrap();
		}
		previous_end = range.end;
	}
	output.push_str(&svg[previous_end..]);
	Ok(output)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Render, RenderParams, RenderSvgSegmentList, SvgRender};
	use core_types::list::{Item, List, NodeIdPath};
	use core_types::{ATTR_DIMENSIONS, ATTR_EDITOR_LAYER_PATH};
	use glam::DVec2;
	use graphic_types::{Artboard, Graphic, Vector};
	use kurbo::Shape;

	#[test]
	fn layer_ids_escape_invalid_characters_and_start_with_a_name_character() {
		for (name, expected) in [
			("Layer", "Layer"),
			("2 shapes", "_2_20_shapes"),
			("a<&\"", "a_3c__26__22_"),
			("画", "画"),
			("my:doughnut", "my:doughnut"),
			("café", "café"),
			("-dot.name", "_-dot.name"),
		] {
			assert_eq!(id_from_name(name), expected);
		}
	}

	#[test]
	fn layer_ids_are_unique_across_layers_and_generated_definitions() {
		let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"><defs><linearGradient id="Shape"/><g data-graphite-layer-name="Shape"/></defs><g data-graphite-layer-name="Shape"/><g data-graphite-layer-name="Shape"/><g data-graphite-layer-name="Shape_2"/></svg>"#;
		let output = finish_svg_layer_ids(svg).unwrap();
		let document = usvg::roxmltree::Document::parse(&output).unwrap();
		let ids: Vec<_> = document.descendants().filter_map(|node| node.attribute("id")).collect();
		assert_eq!(ids, ["Shape", "Shape_2", "Shape_3", "Shape_2_2"]);
		assert!(!output.contains(LAYER_NAME_ATTRIBUTE));
	}

	#[test]
	fn exported_layer_ids_cover_artboards_groups_and_shapes_without_naming_the_canvas() {
		let path = |id| NodeIdPath::from(vec![NodeId(id)]);
		let shape = || Vector::item_from_bezpath(&kurbo::Rect::new(0., 0., 10., 10.).to_path(0.1));
		let mut shapes = List::new();
		shapes.push(Item::new_from_element(Graphic::Vector(Box::new(shape().with_attribute(ATTR_EDITOR_LAYER_PATH, path(2))))));
		shapes.push(Item::new_from_element(Graphic::Vector(Box::new(shape().with_attribute(ATTR_EDITOR_LAYER_PATH, path(3))))));
		shapes.push(Item::new_from_element(Graphic::Vector(Box::new(shape()))));
		let group = Item::new_from_element(Graphic::GraphicList(shapes)).with_attribute(ATTR_EDITOR_LAYER_PATH, path(1));
		let artboard = Item::new_from_element(Artboard::new(List::new_from_item(group)))
			.with_attribute(ATTR_EDITOR_LAYER_PATH, path(4))
			.with_attribute(ATTR_DIMENSIONS, DVec2::splat(100.));
		let artwork = List::new_from_item(artboard);
		let names = SvgLayerNames(Arc::new(
			[(1, "Group"), (2, "Shape"), (3, "Shape"), (4, "Artboard")]
				.into_iter()
				.map(|(id, name)| (vec![NodeId(id)], name.to_string()))
				.collect(),
		));
		for for_export in [false, true] {
			let mut render = SvgRender::new();
			artwork.render_svg(
				&mut render,
				&RenderParams {
					for_export,
					svg_layer_names: names.clone(),
					..Default::default()
				},
			);
			render.format_svg(DVec2::ZERO, DVec2::splat(100.));
			let svg = render.svg.to_svg_string();
			let output = finish_svg_layer_ids(&svg).unwrap();
			let document = usvg::roxmltree::Document::parse(&output).unwrap();
			let ids: Vec<_> = document.descendants().filter_map(|node| node.attribute("id")).collect();
			assert_eq!(ids, if for_export { vec!["Artboard", "Group", "Shape", "Shape_2"] } else { vec![] });
			assert!(document.root_element().attribute("id").is_none());
			assert!(!output.contains(LAYER_NAME_ATTRIBUTE));
		}
	}
}
