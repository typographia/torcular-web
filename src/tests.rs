use super::*;
use torcular_syntax::lopdf::{dictionary, Document as LopdfDocument, Object, Stream, StringFormat};

fn sample_pdf() -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 10 10 Td (hello) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// Three or more pages whose content streams read `Page <n>`.
fn pages_pdf(pages: u32) -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let mut kids = Vec::new();
    for number in 1..=pages {
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            format!("BT 12 Tf 72 720 Td (Page {number}) Tj ET").into_bytes(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
        });
        kids.push(Object::Reference(page_id));
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => i64::from(pages),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    document.trailer.set("Root", Object::Reference(catalog_id));
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

fn page_contents(bytes: &[u8]) -> Vec<Vec<u8>> {
    let document = LopdfDocument::load_mem(bytes).expect("parses");
    document
        .get_pages()
        .values()
        .map(|id| {
            let mut content = document.get_page_content(*id);
            while matches!(content.last().copied(), Some(b'\n' | b'\r' | b' ')) {
                content.pop();
            }
            content
        })
        .collect()
}

fn page_rotate(bytes: &[u8], page: u32) -> Option<i64> {
    let document = LopdfDocument::load_mem(bytes).expect("parses");
    let id = *document.get_pages().get(&page).expect("page");
    document
        .get_dictionary(id)
        .expect("page dict")
        .get(b"Rotate")
        .ok()
        .and_then(|value| value.as_i64().ok())
}

#[cfg(feature = "edit")]
#[test]
fn page_operations_round_trip() {
    let source = pages_pdf(3);
    let document = TorcularDocument::open(&source).unwrap();

    let extracted = document.extract_pages("1,3").unwrap();
    let extracted_contents = page_contents(&extracted);
    assert_eq!(extracted_contents.len(), 2);
    assert!(extracted_contents[0].ends_with(b"(Page 1) Tj ET"));
    assert!(extracted_contents[1].ends_with(b"(Page 3) Tj ET"));

    let removed = document.remove_pages("2").unwrap();
    let removed_contents = page_contents(&removed);
    assert_eq!(removed_contents.len(), 2);
    assert!(removed_contents[0].ends_with(b"(Page 1) Tj ET"));
    assert!(removed_contents[1].ends_with(b"(Page 3) Tj ET"));

    let rotated = document.rotate_page(2, 90).unwrap();
    assert_eq!(page_contents(&rotated).len(), 3);
    assert_eq!(page_rotate(&rotated, 2), Some(90));
    assert_eq!(page_rotate(&rotated, 1), None);

    let moved = document.move_page(3, 1).unwrap();
    let moved_contents = page_contents(&moved);
    assert_eq!(moved_contents.len(), 3);
    assert!(moved_contents[0].ends_with(b"(Page 3) Tj ET"));
    assert!(moved_contents[1].ends_with(b"(Page 1) Tj ET"));
    assert!(moved_contents[2].ends_with(b"(Page 2) Tj ET"));

    let merged = document.merge_with(&pages_pdf(1)).unwrap();
    let merged_contents = page_contents(&merged);
    assert_eq!(merged_contents.len(), 4);
    assert!(merged_contents[0].ends_with(b"(Page 1) Tj ET"));
    assert!(merged_contents[3].ends_with(b"(Page 1) Tj ET"));
}

#[cfg(feature = "edit")]
#[test]
fn page_insert_import_labels_and_properties_round_trip() {
    let source = pages_pdf(3);
    let document = TorcularDocument::open(&source).unwrap();

    let inserted = document.insert_blank_page(Some(2), None, None).unwrap();
    let contents = page_contents(&inserted);
    assert_eq!(contents.len(), 4);
    assert!(contents[0].ends_with(b"(Page 1) Tj ET"));
    assert!(contents[1].is_empty());
    assert!(contents[2].ends_with(b"(Page 2) Tj ET"));

    let imported = document
        .import_pages(&pages_pdf(1), Some("1".to_string()))
        .unwrap();
    let contents = page_contents(&imported);
    assert_eq!(contents.len(), 4);
    assert!(contents[3].ends_with(b"(Page 1) Tj ET"));

    let labels = document
        .set_page_labels_impl(&["Cover".into(), "a".into(), "b".into()])
        .unwrap();
    let parsed = LopdfDocument::load_mem(&labels).unwrap();
    let page_labels = torcular_content::document_page_labels(&parsed);
    assert_eq!(page_labels[0].label, "Cover");
    assert_eq!(page_labels.len(), 3);

    let tabbed = document.set_page_tab_order(2, "R").unwrap();
    let parsed = LopdfDocument::load_mem(&tabbed).unwrap();
    let page_two = parsed.get_pages()[&2];
    assert_eq!(
        parsed.get_dictionary(page_two).unwrap().get(b"Tabs").unwrap().as_name().unwrap(),
        b"R"
    );

    let acted = document
        .set_page_action(1, "open", Some("app.alert(1)".into()))
        .unwrap();
    let parsed = LopdfDocument::load_mem(&acted).unwrap();
    let page_one = parsed.get_pages()[&1];
    let page = parsed.get_dictionary(page_one).unwrap().clone();
    let aa = page.get_deref(b"AA", &parsed).unwrap().as_dict().unwrap().clone();
    let open = aa.get_deref(b"O", &parsed).unwrap().as_dict().unwrap();
    assert_eq!(open.get(b"S").unwrap().as_name().unwrap(), b"JavaScript");
    let cleared = document.set_page_action(1, "open", None).unwrap();
    let parsed = LopdfDocument::load_mem(&cleared).unwrap();
    let page_one = parsed.get_pages()[&1];
    assert!(parsed
        .get_dictionary(page_one)
        .unwrap()
        .get(b"AA")
        .is_err());

    let transitioned = document
        .set_page_transitions(None, Some("Dissolve".into()), Some(4.0), Some(0.5))
        .unwrap();
    let parsed = LopdfDocument::load_mem(&transitioned).unwrap();
    let page_one = parsed.get_pages()[&1];
    let page = parsed.get_dictionary(page_one).unwrap().clone();
    assert!(page.get(b"Trans").is_ok());
    assert_eq!(page.get(b"Dur").unwrap().as_float().unwrap(), 4.0);
    let removed = document
        .set_page_transitions(None, Some("none".into()), None, None)
        .unwrap();
    let parsed = LopdfDocument::load_mem(&removed).unwrap();
    let page_one = parsed.get_pages()[&1];
    let page = parsed.get_dictionary(page_one).unwrap().clone();
    assert!(page.get(b"Trans").is_err());
    assert!(page.get(b"Dur").is_err());
}

#[cfg(feature = "edit")]
#[test]
fn page_box_edit_round_trips() {
    let source = pages_pdf(3);
    let document = TorcularDocument::open(&source).unwrap();
    let trimmed = document
        .set_page_box_impl("Trim", Some("1-2"), [10.0, 10.0, 600.0, 780.0])
        .expect("sets trim box");
    let parsed = LopdfDocument::load_mem(&trimmed).unwrap();
    for page in 1..=2 {
        let id = parsed.get_pages()[&page];
        let dict = parsed.get_dictionary(id).unwrap();
        let values: Vec<f32> = dict
            .get(b"TrimBox")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_float().unwrap())
            .collect();
        assert_eq!(values, vec![10.0, 10.0, 600.0, 780.0]);
    }
    let page_three = parsed.get_pages()[&3];
    assert!(parsed
        .get_dictionary(page_three)
        .unwrap()
        .get(b"TrimBox")
        .is_err());

    let media = document
        .set_page_box_impl("media", None, [0.0, 0.0, 500.0, 700.0])
        .expect("sets media box");
    let parsed = LopdfDocument::load_mem(&media).unwrap();
    for page in 1..=3 {
        let id = parsed.get_pages()[&page];
        let rect = parsed
            .get_dictionary(id)
            .unwrap()
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(rect[2].as_float().unwrap(), 500.0);
        assert_eq!(rect[3].as_float().unwrap(), 700.0);
    }
    assert!(document
        .set_page_box_impl("bogus", None, [0.0, 0.0, 10.0, 10.0])
        .is_err());
}

/// One page showing two Helvetica runs on one baseline.
fn text_pdf_runs(first: &str, gap: f64, second: &str) -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        format!("BT /F1 12 Tf 20 100 Td ({first}) Tj {gap} 0 Td ({second}) Tj ET").into_bytes(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => Object::Reference(content_id),
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => Object::Reference(font_id) },
        },
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// One page showing `text` in Helvetica.
fn text_pdf(text: &str) -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        format!("BT /F1 12 Tf 20 100 Td ({text}) Tj ET").into_bytes(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => Object::Reference(content_id),
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => Object::Reference(font_id) },
        },
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// One page with a single text AcroForm field named `name`.
fn form_pdf() -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let dr_id = document.add_object(dictionary! {
        "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
    });
    let field_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
    document.objects.insert(
        field_id,
        Object::Dictionary(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::String(b"name".to_vec().into(), StringFormat::Literal),
            "Rect" => vec![
                Object::Integer(50),
                Object::Integer(200),
                Object::Integer(250),
                Object::Integer(230),
            ],
            "P" => Object::Reference(page_id),
        }),
    );
    let acroform_id = document.add_object(dictionary! {
        "Fields" => vec![Object::Reference(field_id)],
        "DA" => Object::String(b"/Helv 10 Tf 0 g".to_vec().into(), StringFormat::Literal),
        "DR" => Object::Reference(dr_id),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "Annots" => vec![Object::Reference(field_id)],
            "Resources" => dictionary! {
                "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
            },
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// A one-page form with two text fields carrying stored values.
fn two_field_form_pdf() -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let dr_id = document.add_object(dictionary! {
        "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
    });
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
    let mut fields = Vec::new();
    let mut field_ids = Vec::new();
    for (index, (name, value)) in [("first", "alpha"), ("second", "beta")].iter().enumerate() {
        let field_id = document.new_object_id();
        document.objects.insert(
            field_id,
            Object::Dictionary(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => Object::String(name.as_bytes().to_vec().into(), StringFormat::Literal),
                "V" => Object::String(value.as_bytes().to_vec().into(), StringFormat::Literal),
                "Rect" => vec![
                    Object::Integer(50),
                    Object::Integer(200 - 40 * index as i64),
                    Object::Integer(250),
                    Object::Integer(230 - 40 * index as i64),
                ],
                "P" => Object::Reference(page_id),
            }),
        );
        fields.push(Object::Reference(field_id));
        field_ids.push(Object::Reference(field_id));
    }
    let acroform_id = document.add_object(dictionary! {
        "Fields" => fields,
        "DA" => Object::String(b"/Helv 10 Tf 0 g".to_vec().into(), StringFormat::Literal),
        "DR" => Object::Reference(dr_id),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "Annots" => field_ids,
            "Resources" => dictionary! {
                "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
            },
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// A two-page sample for cache and damage tests.
fn two_page_pdf() -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let mut kids = Vec::new();
    for text in [b"first".as_slice(), b"second".as_slice()] {
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            format!(
                "BT /F1 12 Tf 10 10 Td ({}) Tj ET",
                String::from_utf8_lossy(text)
            )
            .into_bytes(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        kids.push(Object::Reference(page_id));
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => 2,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn reports_the_page_count_without_a_browser() {
    assert_eq!(page_count(&sample_pdf()).unwrap(), 1);
}

#[test]
fn text_lines_come_from_the_page_content() {
    let document = TorcularDocument::open(&sample_pdf()).unwrap();
    let lines = document.page_text_lines_impl(1).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].text, "hello");
    assert!(lines[0].width > 0.0);
    assert!(lines[0].height > 0.0);
}

#[test]
fn text_runs_follow_page_rotation() {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 10 10 Td (rotated) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Rotate" => 90,
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    let handle = TorcularDocument::open(&bytes).unwrap();
    assert_eq!(handle.page_size_impl(1, 72.0).unwrap(), [792, 612]);
    let (view, rotate, user_unit) = page_geometry_parts(handle.page_info(1).unwrap());
    assert_eq!(view, [0.0, 0.0, 612.0, 792.0]);
    assert_eq!(rotate, 90);
    assert_eq!(user_unit, 1.0);
    let lines = handle.page_text_lines_impl(1).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].text, "rotated");
    // Display space is top-down and the page is rotated 90 degrees, so
    // the unrotated origin (10, 10) stays near the top-left and the text
    // axis becomes top-to-bottom.
    assert!((lines[0].origin_x - 10.0).abs() < 0.5, "{lines:?}");
    assert!((lines[0].origin_y - 10.0).abs() < 0.5, "{lines:?}");
    assert_eq!(lines[0].orientation, -90);
}

#[test]
fn text_layer_splits_table_cells_per_run() {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = document.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 10 10 Td (A) Tj 300 0 Td (B) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => resources_id,
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    let handle = TorcularDocument::open(&bytes).unwrap();
    let lines = handle.page_text_lines_impl(1).unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].text.trim(), "A");
    assert_eq!(lines[1].text, "B");
}

#[test]
fn invisible_ocr_text_is_selectable() {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = document.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    // Render mode 3 is how scanned PDFs carry an invisible OCR layer.
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 3 Tr 10 10 Td (OCR layer) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => resources_id,
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    let handle = TorcularDocument::open(&bytes).unwrap();
    let lines = handle.page_text_lines_impl(1).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].text, "OCR layer");
}

#[test]
fn page_size_matches_the_rendered_pixmap() {
    let document = TorcularDocument::open(&sample_pdf()).unwrap();
    let size = document.page_size_impl(1, 72.0).unwrap();
    assert_eq!(size, [612, 792]);
}

#[test]
fn tiles_reassemble_the_full_raster() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    let tile = 128u32;
    let [cols, rows] = document.tile_grid_impl(1, 72.0, tile).unwrap();
    let [width, height] = document.page_size_impl(1, 72.0).unwrap();
    let mut stitched = vec![0u8; width as usize * height as usize * 4];
    for ty in 0..rows {
        for tx in 0..cols {
            let tile_bytes = document.render_tile_impl(1, 72.0, tx, ty, tile).unwrap();
            let tw = (width - tx * tile).min(tile) as usize;
            let th = (height - ty * tile).min(tile) as usize;
            assert_eq!(tile_bytes.len(), tw * th * 4);
            for row in 0..th {
                let dst = (ty as usize * tile as usize + row) * width as usize * 4
                    + tx as usize * tile as usize * 4;
                let src = row * tw * 4;
                stitched[dst..dst + tw * 4].copy_from_slice(&tile_bytes[src..src + tw * 4]);
            }
        }
    }
    // The stitched tiles must equal a straight full-page raster.
    let mut full = TorcularDocument::open(&sample_pdf()).unwrap();
    let info = full.page_info(1).unwrap().clone();
    let display_list = full.page_display_list(&info).unwrap();
    let viewport = Viewport::from_page_box(&info.page_box, 72.0);
    let pixmap = render(&display_list, &viewport).unwrap();
    assert_eq!(stitched, straight_alpha(pixmap.data()));
}

#[cfg(feature = "edit")]
#[test]
fn form_values_round_trip_through_save() {
    let bytes = form_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .save_with_values_impl(
            &[FieldValue {
                name: "name".to_string(),
                value: "hello".to_string(),
            }],
            false,
            false,
        )
        .expect("fills and saves");
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let field = fields.iter().find(|field| field.name == "name").unwrap();
    assert_eq!(field.value.as_deref(), Some("hello"));
    assert_eq!(field.page, Some(1));
    assert!(field.rect.is_some());
    assert_eq!(field.widgets.len(), 1);
}

#[cfg(feature = "edit")]
#[test]
fn form_spec_edits_fields_and_values_through_the_handle() {
    let bytes = form_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let spec = serde_json::json!({
        "fields": [
            {"name": "name", "flags": 0, "user_name": "Full name"},
            {"name": "fresh", "add_field": {"field_type": "text", "page": 0,
                "rect": [20, 40, 220, 70]}, "flags": 0}
        ],
        "values": {"name": "updated"}
    });
    let (saved, report) = editing
        .edit_form_spec_impl(&spec, false, true)
        .expect("edits form");
    assert_eq!(report.fields, 2);
    assert_eq!(report.added, 1);
    assert_eq!(report.removed, 0);
    assert_eq!(report.values, 1);
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let name = fields.iter().find(|field| field.name == "name").unwrap();
    assert_eq!(name.value.as_deref(), Some("updated"));
    assert_eq!(name.user_name.as_deref(), Some("Full name"));
    assert!(fields.iter().any(|field| field.name == "fresh"));

    let remove = serde_json::json!([{"name": "name", "remove_field": true}]);
    let (saved, report) = TorcularDocument::open_for_editing(&saved)
        .unwrap()
        .edit_form_spec_impl(&remove, false, false)
        .expect("removes field");
    assert_eq!(report.removed, 1);
    let remaining = torcular_content::document_form_fields(
        &TorcularDocument::open(&saved).unwrap().document,
    );
    assert!(remaining.iter().all(|field| field.name != "name"));

    let read_only = TorcularDocument::open(&bytes).unwrap();
    assert!(read_only.edit_form_spec_impl(&spec, false, false).is_err());
}

#[cfg(feature = "edit")]
#[test]
fn outline_edit_round_trip_through_the_handle() {
    let bytes = pages_pdf(2);
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    assert!(document.outline_entries_impl().unwrap().is_empty());
    let (saved, report) = document
        .edit_outline_impl(
            &[
                torcular_write::outline::OutlineEdit::Add {
                    parent: None,
                    index: None,
                    title: "Chapter".into(),
                    page: Some(2),
                    uri: None,
                    style: Some(1),
                    color: Some([0.0, 0.5, 1.0]),
                    open: true,
                },
                torcular_write::outline::OutlineEdit::Add {
                    parent: None,
                    index: None,
                    title: "Docs".into(),
                    page: None,
                    uri: Some("https://example.org".into()),
                    style: None,
                    color: None,
                    open: true,
                },
            ],
            true,
        )
        .expect("outline edit");
    assert_eq!(report.added, 2);
    assert!(saved.starts_with(&bytes));
    let reopened = TorcularDocument::open(&saved).unwrap();
    let entries = reopened.outline_entries_impl().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].title, "Chapter");
    assert_eq!(entries[0].page, Some(2));
    assert_eq!(entries[1].uri.as_deref(), Some("https://example.org"));
}

#[cfg(feature = "edit")]
#[test]
fn attachment_edits_round_trip_through_the_handle() {
    let bytes = pages_pdf(2);
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    let attachment = torcular_write::attachments::Attachment {
        name: "data.json".into(),
        description: Some("Payload".into()),
        mime_type: Some("application/json".into()),
        created: None,
        modified: None,
        af_relationship: Some("Data".into()),
        data: b"{\"ok\":true}".to_vec(),
    };
    let (saved, report) = document
        .edit_attachments_impl(&[], std::slice::from_ref(&attachment), true)
        .expect("adds attachment");
    assert_eq!(report.added, 1);
    assert_eq!(report.total, 1);
    assert!(saved.starts_with(&bytes));

    let reopened = TorcularDocument::open(&saved).unwrap();
    let attachments = torcular_content::document_attachments(&reopened.document);
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].name, "data.json");
    let stream = reopened
        .document
        .get_object(attachments[0].stream.unwrap())
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(stream.get_plain_content().unwrap(), b"{\"ok\":true}");

    let editing = TorcularDocument::open_for_editing(&saved).unwrap();
    let (removed, report) = editing
        .edit_attachments_impl(&["data.json".to_string()], &[], false)
        .expect("removes attachment");
    assert_eq!(report.removed, 1);
    assert_eq!(report.total, 0);
    assert!(torcular_content::document_attachments(
        &TorcularDocument::open(&removed).unwrap().document
    )
    .is_empty());

    let read_only = TorcularDocument::open(&bytes).unwrap();
    assert!(read_only
        .edit_attachments_impl(&[], std::slice::from_ref(&attachment), false)
        .is_err());
}

#[cfg(feature = "edit")]
#[test]
fn preflight_and_optimize_round_trip_through_the_handle() {
    let bytes = pages_pdf(2);
    let reading = TorcularDocument::open(&bytes).unwrap();
    let report = reading
        .preflight_impl(torcular_write::preflight::PreflightProfile::Audit)
        .expect("preflight");
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    assert_eq!(report.page_count, 2);
    assert_eq!(report.status, "pass");

    let (optimized, optimize_report) = document
        .optimize_impl(&torcular_write::optimize::OptimizeOptions::default())
        .expect("optimize");
    assert!(optimized.len() <= bytes.len());
    assert_eq!(optimize_report.output_bytes, optimized.len());
    let reloaded = TorcularDocument::open(&optimized).unwrap();
    assert_eq!(reloaded.document.get_pages().len(), 2);

    let linearized_options = torcular_write::optimize::OptimizeOptions {
        linearize: true,
        keep_original_if_larger: false,
        ..torcular_write::optimize::OptimizeOptions::default()
    };
    let (linearized, linearized_report) = document
        .optimize_impl(&linearized_options)
        .expect("linearize");
    assert!(linearized_report.linearized_output);
    assert!(torcular_syntax::linearization(&linearized).is_some());
    assert_eq!(
        TorcularDocument::open(&linearized)
            .unwrap()
            .document
            .get_pages()
            .len(),
        2
    );

    let protect_options = torcular_write::protect::ProtectOptions {
        user_password: "old".to_string(),
        ..torcular_write::protect::ProtectOptions::default()
    };
    let (protected, _) = document
        .protect_impl(&protect_options)
        .expect("protect source");
    let protect_handle =
        TorcularDocument::open_for_editing_with_password(&protected, "old").unwrap();
    let reencrypt_options = torcular_write::optimize::OptimizeOptions {
        input_password: Some("old".to_string()),
        protect: Some(torcular_write::protect::ProtectOptions {
            user_password: "new".to_string(),
            ..torcular_write::protect::ProtectOptions::default()
        }),
        ..torcular_write::optimize::OptimizeOptions::default()
    };
    let (reencrypted, report) = protect_handle
        .optimize_impl(&reencrypt_options)
        .expect("reencrypt");
    assert!(report.input_encrypted);
    assert!(report.output_encrypted);
    assert!(PdfFile::from_bytes(reencrypted.clone())
        .document_with_password(Some("old"))
        .is_err());
    let unlocked = TorcularDocument::open_with_password(&reencrypted, "new").unwrap();
    assert_eq!(unlocked.document.get_pages().len(), 2);
}

#[cfg(feature = "edit")]
#[test]
fn protect_round_trips_through_the_handle() {
    let bytes = sample_pdf();
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    let options = torcular_write::protect::ProtectOptions {
        user_password: "reader".to_string(),
        owner_password: Some("owner".to_string()),
        permissions: torcular_write::protect::ProtectPermissions {
            allow_copying: false,
            allow_printing: true,
            allow_high_quality_printing: false,
            ..torcular_write::protect::ProtectPermissions::default()
        },
        encrypt_metadata: true,
    };
    let (protected, report) = document.protect_impl(&options).expect("protect");
    assert_eq!(report.version, 5);
    assert_eq!(report.revision, 6);
    assert_eq!(report.algorithm, "AES-256");
    assert_eq!(report.output_bytes, protected.len());
    assert!(PdfFile::from_bytes(protected.clone())
        .document_with_password(None)
        .is_err());
    let unlocked = TorcularDocument::open_with_password(&protected, "reader").unwrap();
    assert_eq!(unlocked.document.get_pages().len(), 1);
    assert!(unlocked.document.was_encrypted());
    let read_only = TorcularDocument::open(&bytes).unwrap();
    assert!(read_only.protect_impl(&options).is_err());
    let protected_editing =
        TorcularDocument::open_for_editing_with_password(&protected, "reader").unwrap();
    assert!(protected_editing.protect_impl(&options).is_err());
}

#[cfg(feature = "edit")]
#[test]
fn sanitize_round_trips_through_the_handle() {
    let bytes = sample_pdf();
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    let options = torcular_write::sanitize::SanitizeOptions::default();
    let (cleaned, report) = document.sanitize_impl(&options).expect("sanitize");
    assert_eq!(report.output_bytes, cleaned.len());
    assert_eq!(report.removed_annotations, 0);
    let reloaded = TorcularDocument::open(&cleaned).unwrap();
    assert_eq!(reloaded.document.get_pages().len(), 1);
    let read_only = TorcularDocument::open(&bytes).unwrap();
    assert!(read_only.sanitize_impl(&options).is_err());
}

#[cfg(feature = "edit")]
#[test]
fn sanitize_and_redaction_close_the_decrypt_reencrypt_loop() {
    let bytes = sample_pdf();
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    let protected = document
        .protect_impl(&torcular_write::protect::ProtectOptions {
            user_password: "old".to_string(),
            ..torcular_write::protect::ProtectOptions::default()
        })
        .expect("protect")
        .0;
    let encrypted = TorcularDocument::open_for_editing_with_password(&protected, "old").unwrap();
    let crypto = torcular_write::protect::CryptoOptions {
        input_password: Some("old".to_string()),
        protect: Some(torcular_write::protect::ProtectOptions {
            user_password: "new".to_string(),
            ..torcular_write::protect::ProtectOptions::default()
        }),
    };
    let (sanitized, report) = encrypted
        .sanitize_with_impl(
            &torcular_write::sanitize::SanitizeOptions::default(),
            &crypto,
        )
        .expect("sanitize");
    assert!(report.input_encrypted);
    assert!(report.output_encrypted);
    assert!(PdfFile::from_bytes(sanitized.clone())
        .document_with_password(Some("old"))
        .is_err());
    assert!(PdfFile::from_bytes(sanitized)
        .document_with_password(Some("new"))
        .is_ok());

    let (redacted, report) = encrypted
        .apply_redactions_with_impl(&[[1.0, 0.0, 0.0, 612.0, 792.0]], false, false, &crypto)
        .expect("redact");
    assert!(report.input_encrypted);
    assert!(report.output_encrypted);
    assert!(PdfFile::from_bytes(redacted)
        .document_with_password(Some("new"))
        .is_ok());
}

#[cfg(feature = "edit")]
#[test]
fn flatten_annotations_burns_highlight_through_the_handle() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let annotated = editing
        .add_highlight_impl(1, &[[10.0, 10.0, 30.0, 20.0]], None, false)
        .expect("highlight");
    let annotated_editing = TorcularDocument::open_for_editing(&annotated).unwrap();
    let (flattened, count) = annotated_editing
        .flatten_annotations_impl(None, false)
        .expect("flatten");
    assert_eq!(count, 1);
    let reopened = TorcularDocument::open(&flattened).unwrap();
    let annotations = torcular_content::document_annotations(&reopened.document);
    assert!(annotations.is_empty(), "{annotations:?}");
    let page = reopened.document.get_pages()[&1];
    let content = reopened.document.get_page_content(page);
    assert!(
        String::from_utf8_lossy(&content).contains("Do"),
        "flattened appearance should be painted"
    );
    let read_only = TorcularDocument::open(&annotated).unwrap();
    assert!(read_only.flatten_annotations_impl(None, false).is_err());
}

#[test]
fn a11y_report_exposes_static_issue_summary() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../torcular-content/tests/fixtures/a11y_160f.pdf");
    let bytes = std::fs::read(root).unwrap();
    let document = TorcularDocument::open(&bytes).unwrap();
    let report = torcular_content::a11y::accessibility_report(&document.document).unwrap();
    assert!(report.score <= 100);
    assert!(report.issues.len() <= 100);
}

#[cfg(feature = "edit")]
#[test]
fn export_xfdf_lists_both_fields_and_current_values() {
    let bytes = two_field_form_pdf();
    let document = TorcularDocument::open(&bytes).unwrap();
    let xml = document.export_xfdf().unwrap();
    assert!(xml.contains("<fields>"), "{xml}");
    assert!(!xml.contains("<annots"), "{xml}");
    assert!(xml.contains("name=\"first\""), "{xml}");
    assert!(xml.contains("name=\"second\""), "{xml}");
    assert!(xml.contains("<value>alpha</value>"), "{xml}");
    assert!(xml.contains("<value>beta</value>"), "{xml}");
}

#[cfg(feature = "edit")]
#[test]
fn import_xfdf_round_trips_a_changed_value() {
    let bytes = two_field_form_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let xml = editing.export_xfdf().unwrap();
    let changed = xml.replace("<value>alpha</value>", "<value>gamma</value>");
    assert_ne!(changed, xml);
    let saved = editing.import_xfdf(&changed).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let first = fields.iter().find(|field| field.name == "first").unwrap();
    assert_eq!(first.value.as_deref(), Some("gamma"));
    let second = fields.iter().find(|field| field.name == "second").unwrap();
    assert_eq!(second.value.as_deref(), Some("beta"));
}

#[cfg(feature = "edit")]
#[test]
fn import_xfdf_ignores_unknown_fields() {
    let bytes = two_field_form_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let xml = r#"<?xml version="1.0"?>
            <xfdf xmlns="http://ns.adobe.com/xfdf/">
              <fields>
                <field name="first"><value>known</value></field>
                <field name="absent"><value>ignored</value></field>
              </fields>
            </xfdf>"#;
    let saved = editing.import_xfdf(xml).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let first = fields.iter().find(|field| field.name == "first").unwrap();
    assert_eq!(first.value.as_deref(), Some("known"));
    let second = fields.iter().find(|field| field.name == "second").unwrap();
    assert_eq!(second.value.as_deref(), Some("beta"));
}

#[cfg(feature = "edit")]
#[test]
fn import_xfdf_rejects_malformed_xml_without_panicking() {
    let bytes = two_field_form_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let error = editing
        .import_xfdf_impl(
            "<xfdf><fields><field name=\"first\"><value>x</value></wrong></fields></xfdf>",
        )
        .unwrap_err();
    assert!(error.contains("XFDF parse error"), "{error}");
}

#[cfg(feature = "edit")]
#[test]
fn import_xfdf_requires_editing_like_save() {
    let bytes = two_field_form_pdf();
    let document = TorcularDocument::open(&bytes).unwrap();
    let xml = document.export_xfdf().unwrap();
    let xfdf_error = document.import_xfdf_impl(&xml).unwrap_err();
    let save_error = document
        .save_with_values_impl(&[], false, true)
        .unwrap_err();
    assert_eq!(xfdf_error, save_error);
    assert!(xfdf_error.contains("reopen for editing") || xfdf_error.contains("open_for_editing"));
    assert!(xfdf_error.contains("use open_for_editing"), "{xfdf_error}");
}

#[test]
fn search_highlights_the_exact_glyph_span() {
    let document = TorcularDocument::open(&text_pdf("iiii WWWW")).unwrap();
    let lines = document.page_text_lines_impl(1).unwrap();
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    assert!(!line.glyphs.is_empty(), "line has no glyph boxes");
    let hits = document.search_hits_impl("WWWW", Some(1));
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    // Helvetica: WWWW is about 73% of `iiii WWWW` and starts near 27%.
    // The old proportional highlight would be 44% wide at 44%.
    assert!(
        hit.left > line.left + line.width * 0.2,
        "left {} line {} width {}",
        hit.left,
        line.left,
        line.width
    );
    assert!(
        hit.width > line.width * 0.6 && hit.width < line.width * 0.9,
        "width {} line width {}",
        hit.width,
        line.width
    );
}

#[test]
fn search_matches_and_highlights_across_runs() {
    // 14 pt Td offset → ~0.28 em gap (inside pdfium's [0.102, 0.6]
    // synthetic-space window); 20 pt was 0.78 em which is a column gap.
    let document = TorcularDocument::open(&text_pdf_runs("iiii", 14.0, "WWWW")).unwrap();
    let lines = document.page_text_lines_impl(1).unwrap();
    // Same baseline: the runs share one layout line even though the
    // selectable layer splits them.
    let line_id = lines[0].line_id;
    assert!(lines.iter().all(|line| line.line_id == line_id));
    let line_width: f64 = lines.iter().map(|line| line.width).sum();
    let hits = document.search_hits_impl("iiii WW", Some(1));
    assert_eq!(hits.len(), 1, "{:?}", lines.iter().map(|l| &l.text));
    let hit = &hits[0];
    assert_eq!(hit.match_start, 0.0);
    // The exact union covers both runs.  W is much wider than i, so
    // 4i+gap+2W is ~65% of the sum-of-widths, not the 78% a proportional
    // slice would give (7 of 9 chars).
    assert!(
        hit.width > line_width * 0.5 && hit.width < line_width * 0.95,
        "{} vs {line_width}",
        hit.width
    );
}

#[test]
fn search_finds_line_text_per_page() {
    let document = TorcularDocument::open(&sample_pdf()).unwrap();
    // JS arrays are not usable in native tests; exercise the matching
    // rule through the same text lines the wasm method walks.
    let lines = document.page_text_lines_impl(1).unwrap();
    assert!(lines
        .iter()
        .any(|line| line.text.to_lowercase().contains("hell")));
    assert!(!lines
        .iter()
        .any(|line| line.text.to_lowercase().contains("absent")));
}

#[test]
fn lazy_open_renders_and_extracts_like_eager() {
    let bytes = sample_pdf();
    let mut eager = TorcularDocument::open(&bytes).unwrap();
    let mut lazy = TorcularDocument::open_lazy(&bytes).unwrap();
    assert_eq!(lazy.page_count(), eager.page_count());
    let eager_tile = eager.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    let lazy_tile = lazy.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    assert_eq!(eager_tile, lazy_tile);

    let eager_lines = eager.page_text_lines_impl(1).unwrap();
    let lazy_lines = lazy.page_text_lines_impl(1).unwrap();
    let texts = |lines: &[TextLine]| {
        lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&eager_lines), texts(&lazy_lines));
    // PS page content resolves the lazy page closure instead of lowering the
    // empty shell document.
    let graphics = graphics_pdf();
    let eager_graphics = TorcularDocument::open(&graphics).unwrap();
    let lazy_graphics = TorcularDocument::open_lazy(&graphics).unwrap();
    let eager_content = eager_graphics.page_content_impl(1).unwrap();
    let lazy_content = lazy_graphics.page_content_impl(1).unwrap();
    assert_eq!(lazy_content, eager_content);
    let decoded =
        torcular_content::ps_vm::PageContent::decode(&lazy_content).expect("decode lazy PSPC");
    assert_eq!(decoded.mode(), torcular_content::ps_vm::VmMode::PostScript);
    assert!(
        decoded
            .program()
            .instructions(decoded.program().entry())
            .count()
            > 0
    );
    // The shell holds page dictionaries but not the content stream.
    assert!(lazy.document.objects.len() < eager.document.objects.len());
}

fn graphics_pdf() -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 100 100 re f".to_vec()));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(feature = "edit")]
#[test]
fn lazy_open_can_fill_and_save() {
    let bytes = form_pdf();
    let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
    let saved = lazy
        .save_with_values_impl(
            &[FieldValue {
                name: "name".to_string(),
                value: "lazy".to_string(),
            }],
            false,
            false,
        )
        .expect("lazy save");
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let field = fields.iter().find(|field| field.name == "name").unwrap();
    assert_eq!(field.value.as_deref(), Some("lazy"));
}

/// Outlines resolve named destinations through /Names /Dests; the lazy
/// closure must fetch that name tree and the page ids, but not the page
/// dictionaries (and therefore not their content streams).
/// Name trees nest through /Kids; the accessor must fetch those nodes
/// while still skipping the embedded file streams themselves.
#[test]
fn lazy_attachments_walk_nested_name_trees_without_file_bytes() {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => Object::Reference(pages_id),
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let file_stream_id = document.add_object(Stream::new(
        dictionary! { "Type" => "EmbeddedFile" },
        b"hello".to_vec(),
    ));
    let spec_id = document.add_object(dictionary! {
        "Type" => "Filespec",
        "F" => Object::string_literal("a.txt"),
        "UF" => Object::string_literal("a.txt"),
        "EF" => dictionary! { "F" => Object::Reference(file_stream_id) },
    });
    let leaf_id = document.add_object(dictionary! {
        "Names" => vec![Object::string_literal("a.txt"), Object::Reference(spec_id)],
    });
    let tree_id = document.add_object(dictionary! {
        "Kids" => vec![Object::Reference(leaf_id)],
    });
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "Names" => dictionary! { "EmbeddedFiles" => Object::Reference(tree_id) },
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
    let lazy_reader = lazy.lazy.as_ref().unwrap();
    let document = lazy_reader
        .catalog_document(&lazy.document, b"Names", &[b"EF", b"P"])
        .unwrap();
    let attachments = torcular_content::document_attachments(&document);
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].name, "a.txt");
    assert!(!document.objects.contains_key(&file_stream_id));
}

#[test]
fn lazy_outline_resolves_named_destinations_without_page_content() {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 10 10 Td (body) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => Object::Reference(content_id),
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let outlines_id = document.new_object_id();
    let item_id = document.new_object_id();
    let dests_id = document.new_object_id();
    document.objects.insert(
        outlines_id,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "First" => Object::Reference(item_id),
            "Last" => Object::Reference(item_id),
        }),
    );
    document.objects.insert(
        item_id,
        Object::Dictionary(dictionary! {
            "Title" => Object::string_literal("Chapter"),
            "Parent" => Object::Reference(outlines_id),
            "Dest" => Object::string_literal("D1"),
        }),
    );
    document.objects.insert(
        dests_id,
        Object::Dictionary(dictionary! {
            "Names" => vec![
                Object::string_literal("D1"),
                Object::Array(vec![
                    Object::Reference(page_id),
                    Object::Name(b"Fit".to_vec().into()),
                ]),
            ],
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "Outlines" => Object::Reference(outlines_id),
        "Names" => dictionary! { "Dests" => Object::Reference(dests_id) },
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
    let lazy_reader = lazy.lazy.as_ref().unwrap();
    let document = lazy_reader
        .catalog_document(&lazy.document, b"Outlines", &[b"P", b"EF"])
        .unwrap();
    let items = torcular_content::document_outlines(&document).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Chapter");
    assert_eq!(items[0].page, Some(1));
    assert!(!document.objects.contains_key(&content_id));
}

#[cfg(feature = "edit")]
#[test]
fn ranged_shell_renders_like_eager_and_refuses_saving_holes() {
    use torcular_syntax::lopdf::{LoadOptions, RangeSource, Reader};

    #[derive(Debug)]
    struct MemoryRange {
        bytes: Vec<u8>,
    }

    impl RangeSource for MemoryRange {
        fn len(&self) -> usize {
            self.bytes.len()
        }

        fn read(&self, offset: usize, len: usize) -> Result<Vec<u8>, String> {
            self.bytes
                .get(offset..offset + len)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| format!("read {offset}+{len} past end"))
        }
    }

    let bytes = sample_pdf();
    let eager = TorcularDocument::open(&bytes).unwrap();
    let reader = Reader::with_range_source(
        Box::new(MemoryRange {
            bytes: bytes.clone(),
        }),
        LoadOptions::default(),
    )
    .read_shell()
    .unwrap();
    assert!(reader.is_sparse());
    let ranged = TorcularDocument::from_shell_reader(reader).unwrap();
    assert_eq!(ranged.page_count(), eager.page_count());
    let line_texts = |lines: &[TextLine]| {
        lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        line_texts(&ranged.page_text_lines_impl(1).unwrap()),
        line_texts(&eager.page_text_lines_impl(1).unwrap())
    );
    let error = ranged
        .save_with_values_impl(&[], false, false)
        .expect_err("a sparse buffer must not be serialised");
    assert!(error.contains("range source"), "{error}");
    let annotation_error = ranged
        .add_highlight_impl(1, &[[10.0, 10.0, 20.0, 20.0]], None, false)
        .expect_err("a sparse buffer must not accept annotation edits");
    assert_eq!(annotation_error, error);
}

#[test]
fn lazy_open_resolves_forms_on_demand() {
    let bytes = form_pdf();
    let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
    let form_document = lazy
        .lazy
        .as_ref()
        .unwrap()
        .catalog_document(&lazy.document, b"AcroForm", &[b"P"])
        .unwrap();
    let fields = torcular_content::document_form_fields(&form_document);
    let field = fields.iter().find(|field| field.name == "name").unwrap();
    assert_eq!(field.page, Some(1));
}

#[test]
fn streaming_loader_assembles_sequential_and_range_chunks() {
    let bytes = sample_pdf();
    let half = bytes.len() / 2;

    let mut sequential = PdfLoader::new();
    sequential.set_length(bytes.len() as u32).unwrap();
    sequential.append(&bytes[..half]).unwrap();
    sequential.append(&bytes[half..]).unwrap();
    assert!(sequential.is_complete());
    assert_eq!(sequential.received_bytes() as usize, bytes.len());
    let document = sequential.parse(None, false).unwrap();
    assert_eq!(document.page_count(), 1);

    // Out-of-order ranges, as a JS Range fetcher would deliver them.
    let mut ranged = PdfLoader::new();
    ranged.set_length(bytes.len() as u32).unwrap();
    ranged.append_at(half as u32, &bytes[half..]).unwrap();
    assert!(!ranged.is_complete());
    assert_eq!(ranged.missing_ranges_impl().len(), 1);
    ranged.append_at(0, &bytes[..half]).unwrap();
    assert!(ranged.is_complete());
    let document = ranged.parse(None, false).unwrap();
    assert_eq!(document.page_count(), 1);
}

#[test]
fn streaming_loader_rejects_missing_bytes() {
    let bytes = sample_pdf();
    let half = bytes.len() / 2;
    let mut loader = PdfLoader::new();
    loader.set_length(bytes.len() as u32).unwrap();
    loader.append(&bytes[..half]).unwrap();
    assert!(loader.parse(None, false).is_err());
}

#[cfg(feature = "edit")]
#[test]
fn editing_open_saves_and_read_only_open_refuses() {
    let bytes = sample_pdf();
    let read_only = TorcularDocument::open(&bytes).unwrap();
    assert!(read_only.save_with_values_impl(&[], false, false).is_err());

    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .save_with_values_impl(&[], false, false)
        .expect("saves");
    assert!(!saved.is_empty());
    let reloaded = TorcularDocument::open(&saved).unwrap();
    assert_eq!(reloaded.page_count(), 1);
}

#[test]
fn cache_limits_are_configurable_and_respected() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    // Defaults
    assert_eq!(document.display_max_pages, 4);
    assert_eq!(document.display_max_bytes, 48 * 1024 * 1024);
    assert_eq!(document.text_cache.borrow().max_pages, 8);
    assert_eq!(document.text_cache.borrow().max_bytes, 8 * 1024 * 1024);
    assert_eq!(torcular_render::image_cache_budget(), 64 * 1024 * 1024);

    // Apply tighter limits directly (setCacheLimits's impl does the same
    // through JsValue on wasm; the fields are the mechanism).
    document.display_max_pages = 1;
    document.text_cache.borrow_mut().max_pages = 1;
    torcular_render::set_image_cache_budget(1024);

    // Render two pages; only the most recent stays cached.
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    assert!(document.cache.len() <= 1);

    // Text extraction respects the 1-page limit.
    let _ = document.page_text_lines_impl(1).unwrap();
    assert!(document.text_cache.borrow().entries.len() <= 1);

    // Restore defaults.
    document.display_max_pages = 4;
    document.text_cache.borrow_mut().max_pages = 8;
    torcular_render::set_image_cache_budget(64 * 1024 * 1024);
}

#[test]
fn text_cache_speeds_up_repeat_extraction_and_clears_on_evict() {
    let mut document = TorcularDocument::open(&text_pdf("hello cache")).unwrap();
    let first = document.page_text_lines_impl(1).unwrap();
    // Second call comes from the cache; the result is identical.
    let second = document.page_text_lines_impl(1).unwrap();
    assert_eq!(first, second);

    // forget_page clears the text entry together with the others.
    document.forget_page(1).unwrap();
    let lines = document.page_text_lines_impl(1).unwrap();
    assert_eq!(lines, first);

    // clearCache("text") clears only the text cache.
    document.text_cache.borrow_mut().put(1, lines.clone());
    document.clear_cache("text").unwrap();
    assert!(document.text_cache.borrow().entries.is_empty());
    // Other caches are unaffected (there is nothing to check for a
    // one-page doc, but the call must not panic).
    document.clear_cache("display").unwrap();
    document.clear_cache("raster").unwrap();
    document.clear_cache("images").unwrap();
    document.clear_cache("all").unwrap();
    // Unknown kinds are rejected.
    assert!(document.clear_cache_impl("bogus").is_err());
}

#[test]
fn thumbnails_do_not_populate_the_page_render_caches() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    let (width, height, pixels) = document.thumbnail_impl(1, 120).unwrap();
    assert!(width > 0 && height > 0);
    assert_eq!(pixels.len(), width as usize * height as usize * 4);
    assert!(document.cache.is_empty());
    assert!(!document.raster_cached());
    // The thumbnail's parse is retained separately for the full render.
    assert_eq!(document.preview_cache.len(), 1);
    let renders = document.render_count();
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    assert!(document.raster_cached());
    assert_eq!(document.render_count(), renders + 1);
    assert!(document.preview_cache.is_empty());
    assert_eq!(document.cache.len(), 1);
}

#[test]
fn forgetting_a_page_releases_its_caches_and_rebuilds() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    assert!(document.raster_cached());
    assert!(!document.cache.is_empty());
    document.forget_page(1).unwrap();
    assert!(!document.raster_cached());
    assert!(document.cache.is_empty());
    // Re-rendering after a release rebuilds the display list and bumps
    // the damage token exactly once, like any other cache miss.
    let version = document.page_version_impl(1).unwrap();
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    assert_eq!(document.page_version_impl(1).unwrap(), version + 1);
    assert!(document.raster_cached());
}

#[test]
fn large_pages_bypass_the_full_page_raster() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    assert!(document.raster_cached());

    let mut builder = LopdfDocument::new();
    let pages_id = builder.new_object_id();
    let content_id = builder.add_object(Stream::new(dictionary! {}, b"0 0 10 10 re f".to_vec()));
    let page_id = builder.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 4000.into(), 4000.into()],
        "Contents" => content_id,
    });
    builder.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = builder.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    builder.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    builder.save_to(&mut bytes).unwrap();
    let mut large = TorcularDocument::open(&bytes).unwrap();
    let tile = large.render_tile_impl(1, 72.0, 0, 0, 64).unwrap();
    assert_eq!(tile.len(), 64 * 64 * 4);
    assert!(!large.raster_cached());
}

#[test]
fn cache_reuses_the_display_list_and_invalidate_bumps_the_version() {
    let mut document = TorcularDocument::open(&two_page_pdf()).unwrap();
    assert_eq!(document.page_version_impl(1).unwrap(), 0);
    document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
    let renders_after_first = document.render_count();
    assert_eq!(renders_after_first, 1);
    document.render_tile_impl(1, 72.0, 1, 0, 256).unwrap();
    assert_eq!(document.render_count(), renders_after_first);

    // Tiles at another dpi and another page reuse their display lists.
    document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
    assert_eq!(document.render_count(), renders_after_first);
    document.render_tile_impl(2, 144.0, 0, 0, 256).unwrap();
    assert_eq!(document.render_count(), renders_after_first + 1);
    document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
    assert_eq!(document.render_count(), renders_after_first + 1);

    // Damage: invalidate bumps only that page's version and forces a
    // re-render.
    let before = document.page_version_impl(1).unwrap();
    let other = document.page_version_impl(2).unwrap();
    document.invalidate_impl(1).unwrap();
    assert_eq!(document.page_version_impl(1).unwrap(), before + 1);
    assert_eq!(document.page_version_impl(2).unwrap(), other);
    document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
    assert_eq!(document.render_count(), renders_after_first + 2);
}

#[test]
fn thumbnails_keep_the_page_aspect_ratio() {
    let bytes = sample_pdf();
    let mut document = TorcularDocument::open(&bytes).unwrap();
    let (width, height, pixels) = document.thumbnail_impl(1, 120).unwrap();
    assert!((100..=120).contains(&width), "{width}");
    // US Letter is 8.5x11: the height follows the aspect ratio.
    assert!((height as f64 / width as f64 - 792.0 / 612.0).abs() < 0.02);
    assert_eq!(pixels.len(), width as usize * height as usize * 4);
}

#[test]
fn out_of_range_tiles_and_pages_are_errors_not_panics() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    assert!(document.render_tile_impl(9, 72.0, 0, 0, 256).is_err());
    assert!(document.render_tile_impl(1, 72.0, 99, 0, 256).is_err());
    assert!(document.render_tile_impl(1, 72.0, 0, 0, 0).is_err());
    assert!(document.render_tile_impl(1, -1.0, 0, 0, 256).is_err());
    assert!(document.tile_grid_impl(1, 72.0, 0).is_err());
}

#[test]
fn render_region_matches_the_full_raster_crop() {
    let x = 3u32;
    let y = 17u32;
    let w = 100u32;
    let h = 90u32;
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    let region = document.render_region_impl(1, 72.0, x, y, w, h).unwrap();
    let [width, _height] = document.page_size_impl(1, 72.0).unwrap();

    let mut full = TorcularDocument::open(&sample_pdf()).unwrap();
    let info = full.page_info(1).unwrap().clone();
    let display_list = full.page_display_list(&info).unwrap();
    let viewport = Viewport::from_page_box(&info.page_box, 72.0);
    let pixmap = render(&display_list, &viewport).unwrap();
    let rgba = straight_alpha(pixmap.data());
    let mut expected = Vec::with_capacity(w as usize * h as usize * 4);
    for row in 0..h as usize {
        let src = ((y as usize + row) * width as usize + x as usize) * 4;
        expected.extend_from_slice(&rgba[src..src + w as usize * 4]);
    }
    assert_eq!(region, expected);
}

#[test]
fn render_region_rejects_out_of_bounds() {
    let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
    assert!(document
        .render_region_impl(1, 72.0, 600, 0, 100, 10)
        .is_err());
    assert!(document.render_region_impl(1, 72.0, 0, 0, 0, 10).is_err());
}

#[test]
fn straight_alpha_recovers_partial_alpha_colours() {
    // Premultiplied channels satisfy c <= a, so with a = 51 the straight
    // colour is c * 255 / 51.
    let premultiplied = [51u8, 34, 17, 51];
    let straight = straight_alpha(&premultiplied);
    assert_eq!(straight[3], 51);
    assert_eq!(straight[0], 255);
    assert_eq!(straight[1], (34 * 255 / 51) as u8);
    assert_eq!(straight[2], (17 * 255 / 51) as u8);
    // Opaque and fully transparent pixels stay untouched.
    let edges = [10u8, 20, 30, 255, 0, 0, 0, 0];
    assert_eq!(straight_alpha(&edges), edges.to_vec());
}

#[test]
fn straight_alpha_owned_matches_the_slice_path() {
    let mut pixmap = torcular_render::Pixmap::new(2, 1).unwrap();
    pixmap
        .data_mut()
        .copy_from_slice(&[51, 34, 17, 51, 10, 20, 30, 255]);
    let expected = straight_alpha(pixmap.data());
    assert_eq!(straight_alpha_owned(pixmap), expected);
}

#[test]
fn user_rect_round_trips_display_rect_for_all_rotations() {
    use torcular_layout::{PageBox, Rect};

    let crop = Rect::new(10_000_000, 20_000_000, 610_000_000, 820_000_000);
    let to_micro = |value: f64| (value * 1_000_000.0).round() as i64;
    let display_input = (37.5, 12.25, 120.0, 18.5);
    let user_input = [52.0, 71.0, 211.0, 133.0];
    for rotate in [0, 90, 180, 270] {
        let info = PageInfo {
            index: 1,
            object_id: (1, 0),
            page_box: PageBox {
                crop,
                rotate,
                ..PageBox::default()
            },
        };
        // display -> user -> display
        let user = user_rect(
            &info,
            display_input.0,
            display_input.1,
            display_input.2,
            display_input.3,
        );
        let user_rect_micro = Rect::new(
            to_micro(user[0]),
            to_micro(user[1]),
            to_micro(user[2]),
            to_micro(user[3]),
        );
        let display = display_rect(&info, user_rect_micro);
        for (expected, actual) in [
            display_input.0,
            display_input.1,
            display_input.2,
            display_input.3,
        ]
        .into_iter()
        .zip([display.0, display.1, display.2, display.3])
        {
            assert!(
                (expected - actual).abs() < 1e-4,
                "rotate {rotate}: expected {expected}, got {actual}"
            );
        }
        // user -> display -> user
        let user_micro = Rect::new(
            to_micro(user_input[0]),
            to_micro(user_input[1]),
            to_micro(user_input[2]),
            to_micro(user_input[3]),
        );
        let display = display_rect(&info, user_micro);
        let recovered = user_rect(&info, display.0, display.1, display.2, display.3);
        for (expected, actual) in user_input.into_iter().zip(recovered) {
            assert!(
                (expected - actual).abs() < 1e-4,
                "rotate {rotate}: expected {expected}, got {actual}"
            );
        }
    }
}

#[cfg(feature = "edit")]
#[test]
fn annotate_spec_creates_freetext_and_link_destinations() {
    let bytes = pages_pdf(2);
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .annotate_spec(
            r#"{"annotations":[
                {"type":"freetext","page":1,"rect":[72,600,272,650],"text":"Note",
                 "fontSize":14,"background":[1,1,0],"align":1},
                {"type":"link","page":1,"rect":[72,500,172,520],"uri":"https://example.org"},
                {"type":"link","page":1,"rect":[72,450,172,470],"destPage":2}
            ]}"#,
            true,
        )
        .expect("annotations");
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = torcular_content::document_annotations(&reloaded.document);
    let free = annotations
        .iter()
        .find(|annotation| annotation.subtype == "FreeText")
        .expect("freetext");
    assert_eq!(free.contents.as_deref(), Some("Note"));
    let links = torcular_content::document_links(&reloaded.document);
    assert!(links
        .iter()
        .any(|link| link.target == torcular_content::LinkTarget::Page(2)));
    assert!(links
        .iter()
        .any(|link| link.target == torcular_content::LinkTarget::Uri("https://example.org".into())));
}

#[cfg(feature = "edit")]
#[test]
fn edit_document_javascript_applies_actions_and_scripts() {
    let bytes = pages_pdf(2);
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .edit_document_javascript_impl(
            r#"{"actions":[{"trigger":"WillSave","script":"app.alert(1)"}],
                "scripts":[{"name":"init","script":"app.alert(2)"}]}"#,
            true,
        )
        .expect("document js");
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let actions = torcular_content::document_actions(&reloaded.document);
    assert_eq!(
        actions.events.get("WS").map(String::as_str),
        Some("app.alert(1)")
    );
    let names = reloaded
        .document
        .catalog()
        .unwrap()
        .get_deref(b"Names", &reloaded.document)
        .unwrap()
        .as_dict()
        .unwrap();
    let js = names
        .get_deref(b"JavaScript", &reloaded.document)
        .unwrap()
        .as_dict()
        .unwrap();
    let pairs = js.get(b"Names").unwrap().as_array().unwrap();
    assert_eq!(pairs[0].as_str().unwrap(), b"init");

    let removed = TorcularDocument::open_for_editing(&saved)
        .unwrap()
        .edit_document_javascript_impl(r#"{"scripts":[{"name":"init","remove":true}]}"#, false)
        .expect("removes script");
    let reloaded = TorcularDocument::open(&removed).unwrap();
    let names = reloaded
        .document
        .catalog()
        .unwrap()
        .get_deref(b"Names", &reloaded.document)
        .unwrap()
        .as_dict()
        .unwrap();
    assert!(names.get(b"JavaScript").is_err());
    let read_only = TorcularDocument::open(&bytes).unwrap();
    assert!(read_only
        .edit_document_javascript_impl(r#"{"scripts":[{"name":"x","script":"1"}]}"#, false)
        .is_err());
}

#[cfg(feature = "edit")]
#[test]
fn annotation_helpers_add_highlight_ink_and_free_text_in_display_space() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();

    let highlight_quad = [50.0, 100.0, 200.0, 20.0];
    let saved = editing
        .add_highlight_impl(1, &[highlight_quad], Some("note"), false)
        .unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = reloaded.annotations_impl(Some(1));
    let highlight = annotations
        .iter()
        .find(|annotation| annotation.subtype == "Highlight")
        .expect("highlight annotation");
    assert_eq!(highlight.contents.as_deref(), Some("note"));
    let rect = highlight.rect.expect("highlight rect");
    assert!((rect.0 - 50.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 100.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 200.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 20.0).abs() < 1e-3, "{rect:?}");

    let strokes = vec![vec![(50.0, 60.0), (150.0, 120.0)]];
    let saved = editing
        .add_ink_impl(1, &strokes, [1.0, 0.0, 0.0], 2.0, false)
        .unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = reloaded.annotations_impl(Some(1));
    let ink = annotations
        .iter()
        .find(|annotation| annotation.subtype == "Ink")
        .expect("ink annotation");
    let rect = ink.rect.expect("ink rect");
    assert!((rect.0 - 50.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 60.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 100.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 60.0).abs() < 1e-3, "{rect:?}");
    assert_eq!(ink.border_width, Some(2.0));
    assert_eq!(ink.border_style.as_deref(), Some("solid"));

    let saved = editing
        .add_free_text_impl(1, [72.0, 80.0, 200.0, 40.0], "hello", 12.0, false)
        .unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = reloaded.annotations_impl(Some(1));
    let free_text = annotations
        .iter()
        .find(|annotation| annotation.subtype == "FreeText")
        .expect("freetext annotation");
    let rect = free_text.rect.expect("freetext rect");
    assert!((rect.0 - 72.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 80.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 200.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 40.0).abs() < 1e-3, "{rect:?}");
}

#[cfg(feature = "edit")]
#[test]
fn annotation_incremental_save_keeps_original_prefix() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let quad = [50.0, 100.0, 200.0, 20.0];
    let incremental = editing.add_highlight_impl(1, &[quad], None, true).unwrap();
    assert!(incremental.starts_with(&bytes));
    assert!(incremental.len() > bytes.len());
    let full = editing.add_highlight_impl(1, &[quad], None, false).unwrap();
    assert!(!full.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&incremental).unwrap();
    assert!(reloaded
        .annotations_impl(Some(1))
        .iter()
        .any(|annotation| annotation.subtype == "Highlight"));
}

#[cfg(feature = "edit")]
#[test]
fn annotation_saves_require_editing_like_form_save() {
    let bytes = sample_pdf();
    let read_only = TorcularDocument::open(&bytes).unwrap();
    let form_error = read_only
        .save_with_values_impl(&[], false, false)
        .unwrap_err();
    let highlight_error = read_only
        .add_highlight_impl(1, &[[50.0, 100.0, 200.0, 20.0]], None, false)
        .unwrap_err();
    let ink_error = read_only
        .add_ink_impl(
            1,
            &[vec![(10.0, 10.0), (20.0, 20.0)]],
            [0.0, 0.0, 0.0],
            1.0,
            false,
        )
        .unwrap_err();
    let free_text_error = read_only
        .add_free_text_impl(1, [72.0, 80.0, 200.0, 40.0], "hello", 12.0, false)
        .unwrap_err();
    assert_eq!(highlight_error, form_error);
    assert_eq!(ink_error, form_error);
    assert_eq!(free_text_error, form_error);
}

#[cfg(feature = "edit")]
#[test]
fn free_text_creation_and_edit_round_trip_contents_and_geometry() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_free_text_styled_impl(
            1,
            [72.0, 80.0, 200.0, 40.0],
            "hello",
            12.0,
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let free_text = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "FreeText")
        .expect("freetext annotation");
    assert_eq!(free_text.contents.as_deref(), Some("hello"));
    let id = free_text.id.expect("object id");

    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id,
                page: 1,
                contents: Some("updated text".to_string()),
                color: Some([0.0, 1.0, 0.0]),
                opacity: None,
                width: None,
                style: None,
                flags: None,
                rect: Some([80.0, 90.0, 220.0, 50.0]),
                font_size: Some(14.0),
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: true,
            },
            true,
        )
        .unwrap();
    assert!(edited.starts_with(&saved), "incremental keeps the prefix");
    let after = TorcularDocument::open(&edited).unwrap();
    let free_text = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(id))
        .expect("edited freetext");
    assert_eq!(free_text.contents.as_deref(), Some("updated text"));
    let rect = free_text.rect.expect("rect");
    assert!((rect.0 - 80.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 90.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 220.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 50.0).abs() < 1e-3, "{rect:?}");
    let dict = after.document.get_dictionary(id).unwrap();
    let ap = dict.get(b"AP").unwrap().as_dict().unwrap();
    let ap_id = ap.get(b"N").unwrap().as_reference().unwrap();
    let stream = after
        .document
        .get_object(ap_id)
        .unwrap()
        .as_stream()
        .unwrap();
    let content = String::from_utf8_lossy(&stream.get_plain_content().unwrap()).into_owned();
    assert!(content.contains("(updated text)"), "{content}");
    assert!(content.contains("/Helv 14.00 Tf"), "{content}");
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_updates_markup_and_ink_appearances() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_markup_impl(
            1,
            AnnotSubtype::Highlight,
            &[[50.0, 100.0, 200.0, 20.0]],
            [1.0, 0.0, 0.0],
            0.4,
            None,
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let highlight = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "Highlight")
        .expect("highlight");
    let highlight_id = highlight.id.expect("highlight id");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id: highlight_id,
                page: 1,
                contents: Some("edited".to_string()),
                color: Some([0.0, 1.0, 0.0]),
                opacity: Some(0.7),
                width: Some(2.0),
                style: None,
                flags: None,
                rect: Some([60.0, 110.0, 140.0, 24.0]),
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let highlight = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(highlight_id))
        .expect("edited highlight");
    assert_eq!(highlight.contents.as_deref(), Some("edited"));
    assert_eq!(highlight.color, Some([0.0, 1.0, 0.0]));
    let rect = highlight.rect.expect("rect");
    assert!((rect.0 - 60.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 110.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 140.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 24.0).abs() < 1e-3, "{rect:?}");

    let saved = editing
        .add_ink_impl(
            1,
            &[vec![(20.0, 20.0), (120.0, 80.0)]],
            [0.0, 0.0, 0.0],
            1.0,
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let ink = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "Ink")
        .expect("ink");
    let ink_id = ink.id.expect("ink id");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id: ink_id,
                page: 1,
                contents: None,
                color: Some([0.0, 0.0, 1.0]),
                opacity: Some(0.5),
                width: Some(3.0),
                style: None,
                flags: None,
                rect: None,
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: true,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let ink = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(ink_id))
        .expect("edited ink");
    assert_eq!(ink.color, Some([0.0, 0.0, 1.0]));
    let dict = after.document.get_dictionary(ink_id).unwrap();
    let ap = dict.get(b"AP").unwrap().as_dict().unwrap();
    let ap_id = ap.get(b"N").unwrap().as_reference().unwrap();
    let stream = after
        .document
        .get_object(ap_id)
        .unwrap()
        .as_stream()
        .unwrap();
    let content = String::from_utf8_lossy(&stream.get_plain_content().unwrap()).into_owned();
    assert!(content.contains("0.000 0.000 1.000 RG"), "{content}");
    assert!(content.contains("3.000 w"), "{content}");
}

#[cfg(feature = "edit")]
#[test]
fn add_caret_and_text_stamp_use_display_space_geometry() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_caret_impl(
            1,
            [100.0, 120.0, 12.0, 24.0],
            [0.0, 0.0, 1.0],
            0.5,
            Some("caret note"),
            false,
        )
        .unwrap();
    let caret_document = TorcularDocument::open_for_editing(&saved).unwrap();
    let saved = caret_document
        .add_text_stamp_impl(
            1,
            [200.0, 200.0, 160.0, 50.0],
            "Approved",
            "APPROVED",
            [0.8, 0.1, 0.1],
            2.0,
            Some("stamp note"),
            true,
        )
        .unwrap();
    assert!(saved.starts_with(&caret_document.current_bytes_impl().unwrap()));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = reloaded.annotations_impl(Some(1));
    let caret = annotations
        .iter()
        .find(|annotation| annotation.subtype == "Caret")
        .expect("caret");
    assert_eq!(caret.contents.as_deref(), Some("caret note"));
    let caret_rect = caret.rect.expect("caret rect");
    assert!((caret_rect.0 - 100.0).abs() < 1e-3, "{caret_rect:?}");
    assert!((caret_rect.1 - 120.0).abs() < 1e-3, "{caret_rect:?}");
    assert!((caret_rect.2 - 12.0).abs() < 1e-3, "{caret_rect:?}");
    assert!((caret_rect.3 - 24.0).abs() < 1e-3, "{caret_rect:?}");
    let stamp = annotations
        .iter()
        .find(|annotation| annotation.subtype == "Stamp")
        .expect("stamp");
    assert_eq!(stamp.contents.as_deref(), Some("stamp note"));
    let stamp_rect = stamp.rect.expect("stamp rect");
    assert!((stamp_rect.0 - 200.0).abs() < 1e-3, "{stamp_rect:?}");
    assert!((stamp_rect.1 - 200.0).abs() < 1e-3, "{stamp_rect:?}");
    assert!((stamp_rect.2 - 160.0).abs() < 1e-3, "{stamp_rect:?}");
    assert!((stamp_rect.3 - 50.0).abs() < 1e-3, "{stamp_rect:?}");
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_refuses_missing_targets() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let error = editing
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id: (9999, 0),
                page: 1,
                contents: Some("x".to_string()),
                color: None,
                opacity: None,
                width: None,
                style: None,
                flags: None,
                rect: None,
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap_err();
    assert!(error.contains("annotation"), "{error}");
}

#[cfg(feature = "edit")]
#[test]
fn current_bytes_returns_the_editing_source_and_refuses_read_only() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    assert_eq!(editing.current_bytes_impl().unwrap(), bytes);
    let read_only = TorcularDocument::open(&bytes).unwrap();
    let error = read_only.current_bytes_impl().unwrap_err();
    assert!(error.contains("open_for_editing"), "{error}");
}
#[cfg(feature = "edit")]
#[test]
fn set_metadata_writes_only_the_given_keys_and_keeps_the_prefix() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .set_metadata_impl(&[("title".to_string(), "Hello".to_string())], true, true)
        .expect("saves");
    assert!(saved.starts_with(&bytes), "incremental keeps the prefix");

    let reloaded = TorcularDocument::open(&saved).unwrap();
    let metadata = torcular_content::document_metadata(&reloaded.document);
    assert_eq!(metadata.title.as_deref(), Some("Hello"));
    // Untouched keys stay absent.
    assert_eq!(metadata.author, None);
}

#[cfg(feature = "edit")]
#[test]
fn set_metadata_ignores_unknown_keys() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .set_metadata_impl(&[("nonsense".to_string(), "x".to_string())], false, false)
        .expect("saves");
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let metadata = torcular_content::document_metadata(&reloaded.document);
    assert_eq!(metadata.title, None);
}

#[cfg(feature = "edit")]
#[test]
fn apply_redactions_removes_the_text_and_reports_work() {
    let bytes = text_pdf("SECRET");
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    // The fixture paints on a 612x792 page; one full-page region.
    let (saved, report) = editing
        .apply_redactions_impl(&[[1.0, 0.0, 0.0, 612.0, 792.0]], false, false)
        .expect("redacts");
    assert_eq!(report.pages_touched, 1);
    assert!(report.operations_removed > 0, "{report:?}");
    assert!(
        !report.saved_incrementally,
        "object removal forces a rewrite"
    );
    assert!(saved.len() > 0);

    let reloaded = TorcularDocument::open(&saved).unwrap();
    let lines = reloaded.page_text_lines_impl(1).unwrap();
    assert!(
        lines.iter().all(|line| !line.text.contains("SECRET")),
        "redacted text must be gone: {lines:?}"
    );
}

#[cfg(feature = "edit")]
#[test]
fn apply_redactions_refuses_a_read_only_handle() {
    let bytes = text_pdf("SECRET");
    let read_only = TorcularDocument::open(&bytes).unwrap();
    let error = read_only
        .apply_redactions_impl(&[[1.0, 0.0, 0.0, 612.0, 792.0]], false, false)
        .unwrap_err();
    let form_error = read_only
        .save_with_values_impl(&[], false, false)
        .unwrap_err();
    assert_eq!(error, form_error);
}
#[cfg(feature = "edit")]
#[test]
fn add_markup_creates_an_underline_and_keeps_the_prefix() {
    let bytes = text_pdf("under me");
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_markup_impl(
            1,
            AnnotSubtype::Underline,
            &[[72.0, 100.0, 80.0, 12.0]],
            [1.0, 0.0, 0.0],
            1.0,
            None,
            true,
        )
        .expect("saves");
    assert!(saved.starts_with(&bytes), "incremental keeps the prefix");

    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = reloaded.annotations_impl(Some(1));
    assert!(
        annotations
            .iter()
            .any(|annotation| annotation.subtype == "Underline"),
        "expected an underline, got {:?}",
        annotations
            .iter()
            .map(|a| a.subtype.clone())
            .collect::<Vec<_>>()
    );
}
#[cfg(feature = "edit")]
#[test]
fn manifest_covers_the_file_and_every_page() {
    let bytes = text_pdf("manifest me");
    let document = TorcularDocument::open_for_editing(&bytes).unwrap();
    let manifest = document.manifest_impl().expect("manifest");
    assert_eq!(manifest.bytes, bytes.len());
    assert_eq!(manifest.pages.len(), 1);
    assert_eq!(manifest.file_sha256.len(), 64);
    assert_eq!(manifest.root_sha256.len(), 64);
}

fn appearance_content(document: &TorcularDocument, annot_id: (u32, u16)) -> String {
    let dict = document.document.get_dictionary(annot_id).unwrap();
    let ap = dict.get(b"AP").unwrap().as_dict().unwrap();
    let appearance_id = ap.get(b"N").unwrap().as_reference().unwrap();
    let stream = document
        .document
        .get_object(appearance_id)
        .unwrap()
        .as_stream()
        .unwrap();
    String::from_utf8_lossy(&stream.get_plain_content().unwrap()).into_owned()
}

fn rotated_sample_pdf(rotate: i64) -> Vec<u8> {
    let mut document = LopdfDocument::load_mem(&sample_pdf()).unwrap();
    let page_id = *document.get_pages().get(&1).unwrap();
    document
        .get_dictionary_mut(page_id)
        .unwrap()
        .set("Rotate", Object::Integer(rotate));
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_restyles_and_moves_a_caret() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_caret_impl(
            1,
            [100.0, 120.0, 12.0, 24.0],
            [0.0, 0.0, 1.0],
            0.5,
            Some("caret note"),
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let caret = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "Caret")
        .expect("caret");
    let id = caret.id.expect("caret id");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id,
                page: 1,
                contents: Some("moved caret".to_string()),
                color: Some([1.0, 0.0, 0.0]),
                opacity: Some(0.25),
                width: Some(2.0),
                style: None,
                flags: None,
                rect: Some([140.0, 160.0, 20.0, 30.0]),
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let caret = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(id))
        .expect("edited caret");
    assert_eq!(caret.contents.as_deref(), Some("moved caret"));
    assert_eq!(caret.color, Some([1.0, 0.0, 0.0]));
    let rect = caret.rect.expect("rect");
    assert!((rect.0 - 140.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 160.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 20.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 30.0).abs() < 1e-3, "{rect:?}");
    let content = appearance_content(&after, id);
    assert!(content.contains("1.0000 0.0000 0.0000 RG"), "{content}");
    assert!(content.contains("2.000 w"), "{content}");
    let dict = after.document.get_dictionary(id).unwrap();
    assert_eq!(dict.get(b"CA").unwrap().as_float().unwrap(), 0.25);
    assert_eq!(
        dict.get(b"BS")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"W")
            .unwrap()
            .as_float()
            .unwrap(),
        2.0
    );
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_rebuilds_a_text_stamp_and_preserves_raw_stamp_artwork() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_text_stamp_impl(
            1,
            [200.0, 200.0, 160.0, 50.0],
            "Approved",
            "APPROVED",
            [0.8, 0.1, 0.1],
            2.0,
            Some("stamp note"),
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let stamp = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "Stamp")
        .expect("stamp");
    let id = stamp.id.expect("stamp id");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id,
                page: 1,
                contents: Some("stamp edited".to_string()),
                color: Some([0.0, 0.0, 1.0]),
                opacity: Some(0.4),
                width: Some(3.0),
                style: None,
                flags: None,
                rect: Some([220.0, 240.0, 180.0, 60.0]),
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let stamp = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(id))
        .expect("edited stamp");
    assert_eq!(stamp.contents.as_deref(), Some("stamp edited"));
    assert_eq!(stamp.color, Some([0.0, 0.0, 1.0]));
    let content = appearance_content(&after, id);
    assert!(content.contains("(APPROVED) Tj"), "{content}");
    assert!(content.contains("0.0000 0.0000 1.0000 RG"), "{content}");
    assert!(content.contains("3.000 w"), "{content}");
    assert!(content.contains("/GS gs"), "{content}");
    assert!(content.contains("180.000 60.000"), "{content}");

    let raw = torcular_write::annotation::create_stamp_annotation;
    let raw_editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let raw_saved = raw_editing
        .save_with_annotation_edit(false, |document| {
            raw(
                document,
                &torcular_write::annotation::StampAnnotation {
                    page: 1,
                    rect: [50.0, 50.0, 150.0, 100.0],
                    name: "Raw".to_string(),
                    appearance: b"q 0 0 1 rg 0 0 100 50 re f Q".to_vec(),
                    contents: Some("raw note".to_string()),
                },
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        })
        .unwrap();
    let raw_reloaded = TorcularDocument::open_for_editing(&raw_saved).unwrap();
    let raw_stamp = raw_reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "Stamp")
        .expect("raw stamp");
    let raw_id = raw_stamp.id.expect("raw id");
    let raw_before = appearance_content(&raw_reloaded, raw_id);
    let raw_edited = raw_reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id: raw_id,
                page: 1,
                contents: Some("raw edited".to_string()),
                color: Some([1.0, 0.0, 0.0]),
                opacity: Some(0.5),
                width: Some(4.0),
                style: None,
                flags: None,
                rect: Some([60.0, 70.0, 120.0, 60.0]),
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: true,
            },
            false,
        )
        .unwrap();
    let raw_after = TorcularDocument::open(&raw_edited).unwrap();
    assert_eq!(appearance_content(&raw_after, raw_id), raw_before);
    let raw_stamp = raw_after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(raw_id))
        .expect("edited raw stamp");
    assert_eq!(raw_stamp.contents.as_deref(), Some("raw edited"));
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_replaces_ink_strokes_and_rect() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_ink_impl(
            1,
            &[vec![(20.0, 20.0), (120.0, 80.0)]],
            [0.0, 0.0, 0.0],
            1.0,
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let ink = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "Ink")
        .expect("ink");
    let id = ink.id.expect("ink id");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id,
                page: 1,
                contents: None,
                color: Some([0.0, 0.0, 1.0]),
                opacity: Some(0.6),
                width: Some(2.5),
                style: None,
                flags: None,
                rect: None,
                font_size: None,
                strokes: Some(vec![
                    vec![(30.0, 40.0), (90.0, 60.0)],
                    vec![(10.0, 100.0), (70.0, 130.0)],
                ]),
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let ink = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(id))
        .expect("edited ink");
    let rect = ink.rect.expect("rect");
    // Display-space stroke bounds: x 10..90, y 40..130.
    assert!((rect.0 - 10.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 40.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 80.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 90.0).abs() < 1e-3, "{rect:?}");
    let content = appearance_content(&after, id);
    assert!(content.contains("0.000 0.000 1.000 RG"), "{content}");
    assert!(content.contains("2.500 w"), "{content}");
    let dict = after.document.get_dictionary(id).unwrap();
    let ink_list = dict.get(b"InkList").unwrap().as_array().unwrap();
    assert_eq!(ink_list.len(), 2);
    assert_eq!(ink_list[0].as_array().unwrap().len(), 4);
    // The AP origin is the derived /Rect lower-left (10, 662 in PDF user space).
    assert!(content.contains("20.000"), "{content}");
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_updates_freetext_styles_and_rebuilds_appearance() {
    let bytes = sample_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_free_text_styled_impl(
            1,
            [72.0, 80.0, 200.0, 40.0],
            "hello",
            12.0,
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let free_text = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "FreeText")
        .expect("freetext");
    let id = free_text.id.expect("id");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id,
                page: 1,
                contents: Some("styled text".to_string()),
                color: Some([0.0, 1.0, 0.0]),
                opacity: Some(0.5),
                width: Some(3.0),
                style: Some("D".to_string()),
                flags: None,
                rect: Some([80.0, 90.0, 220.0, 50.0]),
                font_size: Some(14.0),
                strokes: None,
                background: Some([1.0, 0.0, 0.0]),
                border_color: Some([0.0, 0.0, 1.0]),
                align: Some(1),
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let dict = after.document.get_dictionary(id).unwrap();
    assert_eq!(
        dict.get(b"C").unwrap().as_array().unwrap()[0]
            .as_float()
            .unwrap(),
        1.0
    );
    assert_eq!(dict.get(b"CA").unwrap().as_float().unwrap(), 0.5);
    assert_eq!(dict.get(b"Q").unwrap().as_i64().unwrap(), 1);
    let bs = dict.get(b"BS").unwrap().as_dict().unwrap();
    assert_eq!(bs.get(b"W").unwrap().as_float().unwrap(), 3.0);
    assert_eq!(bs.get(b"S").unwrap().as_name().unwrap(), b"D");
    let mk = dict.get(b"MK").unwrap().as_dict().unwrap();
    assert_eq!(
        mk.get(b"BC").unwrap().as_array().unwrap()[2]
            .as_float()
            .unwrap(),
        1.0
    );
    let content = appearance_content(&after, id);
    assert!(content.contains("/GS gs"), "{content}");
    assert!(content.contains("1 0 0 rg"), "{content}");
    assert!(content.contains("0 0 1 RG 3.00 w [3] 0 d"), "{content}");
    assert!(content.contains("0 1 0 rg"), "{content}");
    assert!(content.contains("(styled text)"), "{content}");
    assert!(content.contains("14.00 Tf"), "{content}");
    let free_text = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(id))
        .expect("edited freetext");
    assert_eq!(free_text.contents.as_deref(), Some("styled text"));
}

#[cfg(feature = "edit")]
#[test]
fn edit_annotation_on_a_rotated_page_round_trips_display_geometry() {
    let bytes = rotated_sample_pdf(90);
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let saved = editing
        .add_free_text_impl(1, [50.0, 100.0, 200.0, 40.0], "rotated", 12.0, false)
        .unwrap();
    let reloaded = TorcularDocument::open_for_editing(&saved).unwrap();
    let free_text = reloaded
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.subtype == "FreeText")
        .expect("freetext");
    let id = free_text.id.expect("id");
    let rect = free_text.rect.expect("rect");
    assert!((rect.0 - 50.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 100.0).abs() < 1e-3, "{rect:?}");
    let edited = reloaded
        .edit_annotation_impl(
            &AnnotationEditRequest {
                id,
                page: 1,
                contents: Some("rotated edit".to_string()),
                color: None,
                opacity: None,
                width: None,
                style: None,
                flags: None,
                rect: Some([60.0, 120.0, 180.0, 30.0]),
                font_size: None,
                strokes: None,
                background: None,
                border_color: None,
                align: None,
                regenerate_appearance: false,
            },
            false,
        )
        .unwrap();
    let after = TorcularDocument::open(&edited).unwrap();
    let free_text = after
        .annotations_impl(Some(1))
        .into_iter()
        .find(|annotation| annotation.id == Some(id))
        .expect("edited freetext");
    let rect = free_text.rect.expect("rect");
    assert!((rect.0 - 60.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.1 - 120.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.2 - 180.0).abs() < 1e-3, "{rect:?}");
    assert!((rect.3 - 30.0).abs() < 1e-3, "{rect:?}");
    assert_eq!(free_text.contents.as_deref(), Some("rotated edit"));
}

#[cfg(feature = "edit")]
#[test]
fn xfdf_round_trips_fields_and_annotations_incrementally() {
    let bytes = two_field_form_pdf();
    let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let annotated_bytes = editing
        .save_with_annotation_edit(false, |document| {
            use torcular_write::annot_model::{
                create_annotation, AnnotSubtype, NewAnnotation,
            };
            create_annotation(
                document,
                &NewAnnotation {
                    page: 1,
                    subtype: AnnotSubtype::Highlight,
                    rect: [50.0, 100.0, 250.0, 120.0],
                    rects: vec![[50.0, 100.0, 250.0, 120.0]],
                    colour: [1.0, 0.0, 0.0],
                    opacity: 0.5,
                    flags: 4,
                    contents: Some("keep".to_string()),
                    author: Some("Ada".to_string()),
                    subject: Some("Review".to_string()),
                    nm: Some("hl-1".to_string()),
                    ..NewAnnotation::default()
                },
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        })
        .unwrap();
    let annotated = TorcularDocument::open_for_editing(&annotated_bytes).unwrap();
    let xml = annotated.export_xfdf().unwrap();
    assert!(xml.contains("<fields>"), "{xml}");
    assert!(xml.contains("<annots>"), "{xml}");
    assert!(xml.contains("<highlight "), "{xml}");
    assert!(xml.contains("name=\"hl-1\""), "{xml}");
    assert!(xml.contains("title=\"Ada\""), "{xml}");
    assert!(xml.contains("subject=\"Review\""), "{xml}");
    assert!(xml.contains("<contents>keep</contents>"), "{xml}");
    assert!(xml.contains("color=\"#ff0000\""), "{xml}");
    assert!(xml.contains("opacity=\"0.5\""), "{xml}");
    let before = annotated.annotations_impl(Some(1)).len();
    let changed = xml
        .replace("<value>alpha</value>", "<value>gamma</value>")
        .replace("<contents>keep</contents>", "<contents>updated</contents>")
        .replace("color=\"#ff0000\"", "color=\"#00ff00\"");
    assert_ne!(changed, xml);
    let saved = annotated.import_xfdf(&changed).unwrap();
    assert!(
        saved.starts_with(&annotated_bytes),
        "XFDF import must append an incremental revision"
    );
    let after = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&after.document);
    let first = fields.iter().find(|field| field.name == "first").unwrap();
    assert_eq!(first.value.as_deref(), Some("gamma"));
    let second = fields.iter().find(|field| field.name == "second").unwrap();
    assert_eq!(second.value.as_deref(), Some("beta"));
    let annotations = after.annotations_impl(Some(1));
    assert_eq!(annotations.len(), before);
    let highlight = annotations
        .iter()
        .find(|annotation| annotation.name.as_deref() == Some("hl-1"))
        .expect("highlight survives");
    assert_eq!(highlight.contents.as_deref(), Some("updated"));
    assert_eq!(highlight.author.as_deref(), Some("Ada"));
    assert_eq!(highlight.subject.as_deref(), Some("Review"));
    assert_eq!(highlight.color, Some([0.0, 1.0, 0.0]));
}

/// Two text fields with `/AA` validate/format actions on the second field.
fn action_form_pdf() -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let dr_id = document.add_object(dictionary! {
        "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
    });
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
    let validate = document.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => Object::String(b"event.value = event.value + '!';".to_vec().into(), StringFormat::Literal),
    });
    let format = document.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => Object::String(b"event.value = '[' + event.value + ']';".to_vec().into(), StringFormat::Literal),
    });
    let keystroke = document.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => Object::String(b"event.rc = false;".to_vec().into(), StringFormat::Literal),
    });
    let mut field_ids = Vec::new();
    for (index, (name, value, actions)) in [
        ("first", "alpha", None),
        (
            "second",
            "beta",
            Some(dictionary! {
                "V" => Object::Reference(validate),
                "F" => Object::Reference(format),
                "K" => Object::Reference(keystroke),
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut dict = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::String(name.as_bytes().to_vec().into(), StringFormat::Literal),
            "V" => Object::String(value.as_bytes().to_vec().into(), StringFormat::Literal),
            "Rect" => vec![
                Object::Integer(50),
                Object::Integer(200 - 40 * index as i64),
                Object::Integer(250),
                Object::Integer(230 - 40 * index as i64),
            ],
            "P" => Object::Reference(page_id),
        };
        if let Some(actions) = actions {
            dict.set("AA", Object::Dictionary(actions));
        }
        let field_id = document.add_object(dict);
        field_ids.push(Object::Reference(field_id));
    }
    let acroform_id = document.add_object(dictionary! {
        "Fields" => field_ids.clone(),
        "DA" => Object::String(b"/Helv 10 Tf 0 g".to_vec().into(), StringFormat::Literal),
        "DR" => Object::Reference(dr_id),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "Annots" => field_ids,
            "Resources" => dictionary! {
                "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
            },
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(feature = "edit")]
#[test]
fn accepted_validate_value_and_field_writes_reach_form_state_and_save() {
    let bytes = action_form_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        assert!(request.code.contains("kind: \"text\""));
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"beta!\",\"updates\":[{\"name\":\"first\",\"value\":\"changed\"}],\"alerts\":[\"checked\"]}"
                .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("second", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("beta!"));
    assert_eq!(result.update_string("first").as_deref(), Some("changed"));
    assert_eq!(result.alerts, ["checked"]);

    let fields = editing.collected_form_fields();
    let first = fields.iter().find(|field| field.name == "first").unwrap();
    let second = fields.iter().find(|field| field.name == "second").unwrap();
    assert_eq!(first.value.as_deref(), Some("changed"));
    assert_eq!(second.value.as_deref(), Some("beta!"));
    let xml = editing.export_xfdf().unwrap();
    assert!(xml.contains("<value>changed</value>"), "{xml}");
    assert!(xml.contains("<value>beta!</value>"), "{xml}");

    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "first")
            .and_then(|field| field.value.as_deref()),
        Some("changed")
    );
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "second")
            .and_then(|field| field.value.as_deref()),
        Some("beta!")
    );
}

#[cfg(feature = "edit")]
#[test]
fn rejected_validate_leaves_pending_form_state_untouched() {
    let bytes = action_form_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|_request: &js::JsRequest<'_>| {
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":false,\"value\":\"bad\",\"updates\":[{\"name\":\"first\",\"value\":\"nope\"}],\"alerts\":[\"rejected\"]}"
                .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("second", "validate", &mut provider)
        .unwrap();
    assert!(!result.accepted);
    let fields = editing.collected_form_fields();
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "first")
            .and_then(|field| field.value.as_deref()),
        Some("alpha")
    );
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "second")
            .and_then(|field| field.value.as_deref()),
        Some("beta")
    );
}

#[cfg(feature = "edit")]
#[test]
fn format_action_does_not_overwrite_the_stored_value() {
    let bytes = action_form_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Format);
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"[beta]\",\"updates\":[],\"alerts\":[]}".to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("second", "format", &mut provider)
        .unwrap();
    assert_eq!(result.value_string().as_deref(), Some("[beta]"));
    let fields = editing.collected_form_fields();
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "second")
            .and_then(|field| field.value.as_deref()),
        Some("beta")
    );
}

#[cfg(feature = "edit")]
#[test]
fn explicit_assignment_overrides_pending_validate_value_on_save() {
    let bytes = action_form_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|_request: &js::JsRequest<'_>| {
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"beta!\",\"updates\":[],\"alerts\":[]}".to_string(),
        ))
    });
    editing
        .run_field_action_with_provider("second", "validate", &mut provider)
        .unwrap();
    let saved = editing
        .save_with_values_impl(
            &[FieldValue {
                name: "second".to_string(),
                value: "manual".to_string(),
            }],
            false,
            false,
        )
        .unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "second")
            .and_then(|field| field.value.as_deref()),
        Some("manual")
    );
}

#[cfg(feature = "xfa")]
fn xfa_script_pdf(template: &str) -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td (Please wait...) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => Object::Reference(pages_id),
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => Object::Reference(content_id),
        "Resources" => dictionary! {},
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let template_stream =
        document.add_object(Stream::new(dictionary! {}, template.as_bytes().to_vec()));
    let acroform_id = document.add_object(dictionary! {
        "Fields" => Vec::<Object>::new(),
        "XFA" => Object::Array(vec![
            Object::string_literal(b"template".to_vec()),
            Object::Reference(template_stream),
        ]),
    });
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "NeedsRendering" => true,
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(all(feature = "xfa", feature = "js-qjs"))]
#[test]
fn xfa_load_scripts_execute_in_quickjs_and_render_updated_values() {
    const TEMPLATE: &str = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
      <subform name="form1" layout="tb">
        <pageSet>
          <pageArea name="Page1">
            <contentArea x="0" y="0" w="400pt" h="400pt"/>
            <medium short="400pt" long="400pt"/>
          </pageArea>
        </pageSet>
        <subform name="body" x="0" y="0" w="400pt" h="400pt">
          <field name="A" x="10pt" y="10pt" w="200pt" h="20pt">
            <ui><textEdit/></ui>
            <font typeface="Helvetica"/>
            <value><text>old</text></value>
            <event activity="initialize">
              <script contentType="application/x-javascript">A.rawValue = "new";</script>
            </event>
          </field>
          <field name="B" x="10pt" y="40pt" w="200pt" h="20pt">
            <ui><textEdit/></ui>
            <font typeface="Helvetica"/>
            <value><text>2</text></value>
          </field>
          <field name="C" x="10pt" y="70pt" w="200pt" h="20pt">
            <ui><textEdit/></ui>
            <font typeface="Helvetica"/>
            <value><text>old C</text></value>
            <calculate>
              <script contentType="application/x-javascript">C.rawValue = xfa.form.form1.body.A.rawValue + B.rawValue;</script>
            </calculate>
          </field>
          <field name="D" x="10pt" y="100pt" w="200pt" h="20pt">
            <ui><textEdit/></ui>
            <font typeface="Helvetica"/>
            <value><text>old D</text></value>
            <calculate>
              <script contentType="application/x-javascript">A.rawValue + "!";</script>
            </calculate>
          </field>
        </subform>
      </subform>
    </template>"#;
    let bytes = xfa_script_pdf(TEMPLATE);
    let mut document = TorcularDocument::open(&bytes).unwrap();
    let mut provider = js::qjs::QjsProvider::new().unwrap();
    let outcome = document
        .run_xfa_load_scripts_with_provider(&mut provider)
        .unwrap();
    assert_eq!(outcome.value_for("A"), Some("new"));
    assert_eq!(outcome.value_for("C"), Some("new2"));
    assert_eq!(outcome.value_for("D"), Some("new!"));
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert!(outcome
        .executed
        .iter()
        .all(|run| run.activity == "initialize" || run.activity == "calculate"));

    let page_info = document.page_info(1).unwrap().clone();
    let render = torcular_content::xfa_page::layout_xfa_page_with_updates(
        &document.document,
        page_info.object_id,
        1,
        &page_info.page_box,
        &FontSearch::bundled(),
        true,
        &outcome.updates,
    )
    .expect("layout")
    .expect("xfa page");
    let texts: String = render
        .layout
        .text_items()
        .iter()
        .map(|item| item.text.clone())
        .collect();
    assert!(texts.contains("new2"), "{texts}");
    assert!(texts.contains("new!"), "{texts}");
    assert!(!texts.contains("old C"), "{texts}");
}

/// Document/page `/AA` + `/OpenAction`, plus rich/choice/button metadata.
fn js_actions_pdf() -> Vec<u8> {
    fn pdf_str(text: &str) -> Object {
        Object::String(text.as_bytes().to_vec().into(), StringFormat::Literal)
    }
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let dr_id = document.add_object(dictionary! {
        "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
    });
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
    let action = |document: &mut LopdfDocument, script: &str| {
        document.add_object(dictionary! {
            "S" => "JavaScript",
            "JS" => pdf_str(script),
        })
    };
    let open_action = action(
        &mut document,
        "this.getField(\"first\").value = \"opened\"; app.alert(\"open\");",
    );
    let save_action = action(&mut document, "this.getField(\"first\").value = \"saved\";");
    let page_open_action = action(
        &mut document,
        "this.getField(\"first\").value = \"page-open\";",
    );
    let page_close_action = action(
        &mut document,
        "this.getField(\"first\").value = \"page-close\";",
    );
    let rich_validate = action(&mut document, "event.value = event.value + '!';");
    let rich_keystroke = action(&mut document, "event.value = \"k:\" + event.change;");
    let print_action = action(
        &mut document,
        "var check = this.getField(\"check\"); check.value = \"Yes\"; check.buttonSetCaption(\"Press\", 0); var checkWidget = check.getWidget(0); checkWidget.caption = \"Go\"; checkWidget.background = [\"G\", 0.75]; var rich = this.getField(\"rich\"); rich.richText = false; rich.richValue = [\"<b>dp</b>\"]; rich.charLimit = 15; rich.alignment = 2; var choice = this.getField(\"choice\"); choice.setItems([[\"Ex\", \"x\"], [\"Why\", \"y\"]]); choice.currentValueIndices = 1; this.getField(\"first\").value = \"printed\"; app.launchURL(\"https://example.test/print\"); doc.calculateNow();",
    );

    let first = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Tx",
        "T" => pdf_str("first"),
        "V" => pdf_str("alpha"),
        "DV" => pdf_str("alpha-default"),
        "Rect" => vec![
            Object::Integer(50),
            Object::Integer(200),
            Object::Integer(250),
            Object::Integer(230),
        ],
        "P" => Object::Reference(page_id),
    });
    let rich = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Tx",
        "T" => pdf_str("rich"),
        "V" => pdf_str("plain"),
        "DV" => pdf_str("plain"),
        "RV" => pdf_str("<p>plain</p>"),
        "Ff" => Object::Integer(33_554_432),
        "MaxLen" => Object::Integer(12),
        "Q" => Object::Integer(1),
        "DA" => pdf_str("/Helv 10 Tf 0 g"),
        "Rect" => vec![
            Object::Integer(50),
            Object::Integer(150),
            Object::Integer(250),
            Object::Integer(180),
        ],
        "P" => Object::Reference(page_id),
        "AA" => dictionary! {
            "V" => Object::Reference(rich_validate),
            "K" => Object::Reference(rich_keystroke),
        },
    });
    let check_off = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 30.into(), 30.into()],
        },
        b"1 g 0 0 30 30 re f".to_vec(),
    ));
    let check_yes = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 30.into(), 30.into()],
        },
        b"0 g 0 0 30 30 re f".to_vec(),
    ));
    let check_rollover = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 30.into(), 30.into()],
        },
        b"0 g 0 0 30 30 re S".to_vec(),
    ));
    let check = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Btn",
        "T" => pdf_str("check"),
        "V" => "Off",
        "Opt" => Object::Array(vec![pdf_str("Yes")]),
        "AP" => dictionary! {
            "N" => dictionary! {
                "Off" => Object::Reference(check_off),
                "Yes" => Object::Reference(check_yes),
            },
            "R" => Object::Reference(check_rollover),
        },
        "Rect" => vec![
            Object::Integer(50),
            Object::Integer(100),
            Object::Integer(80),
            Object::Integer(130),
        ],
        "P" => Object::Reference(page_id),
    });
    let choice = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Ch",
        "T" => pdf_str("choice"),
        "V" => pdf_str("b"),
        "Opt" => Object::Array(vec![
            Object::Array(vec![pdf_str("a"), pdf_str("Alpha")]),
            Object::Array(vec![pdf_str("b"), pdf_str("Beta")]),
        ]),
        "I" => Object::Integer(1),
        "Rect" => vec![
            Object::Integer(100),
            Object::Integer(100),
            Object::Integer(250),
            Object::Integer(130),
        ],
        "P" => Object::Reference(page_id),
    });
    let fields = vec![
        Object::Reference(first),
        Object::Reference(rich),
        Object::Reference(check),
        Object::Reference(choice),
    ];
    let acroform_id = document.add_object(dictionary! {
        "Fields" => fields.clone(),
        "DA" => pdf_str("/Helv 10 Tf 0 g"),
        "DR" => Object::Reference(dr_id),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "MediaBox" => vec![0.into(), 0.into(), 400.into(), 300.into()],
            "Annots" => fields,
            "Resources" => dictionary! {
                "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
            },
            "AA" => dictionary! {
                "O" => Object::Reference(page_open_action),
                "C" => Object::Reference(page_close_action),
            },
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "OpenAction" => Object::Reference(open_action),
        "AA" => dictionary! {
            "WS" => Object::Reference(save_action),
            "DP" => Object::Reference(print_action),
        },
        "AcroForm" => Object::Reference(acroform_id),
    });
    let info_id = document.add_object(dictionary! {
        "Title" => pdf_str("Action Doc"),
        "Author" => pdf_str("Tester"),
        "Subject" => pdf_str("Subject"),
        "Creator" => pdf_str("TorcularTest"),
        "Producer" => pdf_str("Producer"),
    });
    document.trailer.set("Root", catalog_id);
    document.trailer.set("Info", info_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// One text field, page text ("Hello world") and two OCGs (Layer B off).
fn js_context_pdf() -> Vec<u8> {
    fn pdf_str(text: &str) -> Object {
        Object::String(text.as_bytes().to_vec().into(), StringFormat::Literal)
    }
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /Helv 12 Tf 72 700 Td (Hello world) Tj ET".to_vec(),
    ));
    let action = |document: &mut LopdfDocument, script: &str| {
        document.add_object(dictionary! {
            "S" => "JavaScript",
            "JS" => pdf_str(script),
        })
    };
    let validate_script = "var field = this.getField(\"first\"); field.display = display.noView; event.value = [doc.getPageNumWords(0), doc.getPageNthWord(0, 0), doc.getPageNthWord(0, 1), doc.getPageNthWordQuads(0, 0).length, doc.getOCGs().length, doc.getOCGByName(\"Layer B\").name, field.hidden, field.print].join(\",\");";
    let validate = action(&mut document, validate_script);
    let document_script = "var ocgs = doc.getOCGs(); var readOnly = false; try { ocgs[1].state = true; } catch (error) { readOnly = true; } event.value = [ocgs.length, ocgs[0].name, ocgs[0].state, ocgs[1].name, ocgs[1].state, doc.getOCGByName(\"Layer B\").state, readOnly, doc.getPageNthWord(0, 0), doc.getPageNthWord(0, 1), doc.getPageNthWordQuads(0, 0)[0].length].join(\",\");";
    let document_action = action(&mut document, document_script);
    let first = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Tx",
        "T" => pdf_str("first"),
        "V" => pdf_str("value"),
        "F" => Object::Integer(4),
        "Rect" => vec![
            Object::Integer(50),
            Object::Integer(650),
            Object::Integer(250),
            Object::Integer(680),
        ],
        "P" => Object::Reference(page_id),
        "AA" => dictionary! { "V" => Object::Reference(validate) },
    });
    let layer_a = document.add_object(dictionary! {
        "Type" => "OCG",
        "Name" => pdf_str("Layer A"),
    });
    let layer_b = document.add_object(dictionary! {
        "Type" => "OCG",
        "Name" => pdf_str("Layer B"),
    });
    let ocproperties = document.add_object(dictionary! {
        "OCGs" => vec![Object::Reference(layer_a), Object::Reference(layer_b)],
        "D" => dictionary! {
            "Name" => pdf_str("Default"),
            "BaseState" => "ON",
            "OFF" => vec![Object::Reference(layer_b)],
        },
    });
    let fields = vec![Object::Reference(first)];
    let acroform_id = document.add_object(dictionary! {
        "Fields" => fields.clone(),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Annots" => fields,
            "Resources" => dictionary! {
                "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
            },
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
        "OCProperties" => Object::Reference(ocproperties),
        "AA" => dictionary! { "WS" => Object::Reference(document_action) },
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(feature = "edit")]
#[test]
fn field_and_document_actions_receive_page_words_ocgs_and_persist_annotation_flags() {
    let bytes = js_context_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        assert!(
            request
                .code
                .contains("__fields[\"first\"].annotation_flags = 4;"),
            "{}",
            request.code
        );
        assert!(
            request
                .code
                .contains("var __page_text = [{ words: [{ text: \"Hello\""),
            "{}",
            request.code
        );
        assert!(
            request.code.contains(
                "var __ocgs = [{ name: \"Layer A\", state: true }, { name: \"Layer B\", state: false }]"
            ),
            "{}",
            request.code
        );
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"2,Hello,world,5,2,Layer B,true,true\",\"updates\":[],\"alerts\":[],\"mutations\":[{\"name\":\"first\",\"annotation_flags\":36}]}"
                .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("first", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(
        result.value_string().as_deref(),
        Some("2,Hello,world,5,2,Layer B,true,true")
    );
    assert_eq!(
        result
            .mutations
            .iter()
            .find(|mutation| mutation.name == "first")
            .and_then(|mutation| mutation.annotation_flags),
        Some(36)
    );
    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let first = torcular_content::document_form_fields(&reloaded.document)
        .into_iter()
        .find(|field| field.name == "first")
        .unwrap();
    assert_eq!(
        reloaded
            .document
            .get_dictionary(first.object_id.unwrap())
            .unwrap()
            .get(b"F")
            .unwrap()
            .as_i64()
            .unwrap(),
        36
    );

    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::DocumentEvent);
        assert!(
            request.code.contains(
                "var __ocgs = [{ name: \"Layer A\", state: true }, { name: \"Layer B\", state: false }]"
            ),
            "{}",
            request.code
        );
        assert!(
            request
                .code
                .contains("var __page_text = [{ words: [{ text: \"Hello\""),
            "{}",
            request.code
        );
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"2,Layer A,true,Layer B,false,false,true,Hello,world,8\",\"updates\":[],\"alerts\":[]}"
                .to_string(),
        ))
    });
    let document_result = editing
        .run_document_action_with_provider("WillSave", &mut provider)
        .unwrap();
    assert_eq!(
        document_result.value_string().as_deref(),
        Some("2,Layer A,true,Layer B,false,false,true,Hello,world,8")
    );
}

#[cfg(feature = "edit")]
#[test]
fn add_field_mutation_synthesizes_pending_field_and_saves() {
    let bytes = js_context_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|_request: &js::JsRequest<'_>| {
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[{"name":"fresh","value":"Hi"}],"alerts":[],"mutations":[
                {"name":"fresh","add_field":{"field_type":"text","page":0,"rect":[20,40,220,70]},"flags":0,"user_name":"Fresh"}
            ]}"#
            .to_string(),
        ))
    });
    editing
        .run_field_action_with_provider("first", "validate", &mut provider)
        .unwrap();
    let fields = editing.collected_form_fields();
    let fresh = fields.iter().find(|field| field.name == "fresh").unwrap();
    assert_eq!(fresh.value.as_deref(), Some("Hi"));
    assert_eq!(fresh.user_name.as_deref(), Some("Fresh"));
    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let fresh = fields.iter().find(|field| field.name == "fresh").unwrap();
    assert_eq!(fresh.value.as_deref(), Some("Hi"));
    assert_eq!(fresh.user_name.as_deref(), Some("Fresh"));
    assert_eq!(fresh.field_type, torcular_content::FieldType::Text);
}

#[cfg(feature = "edit")]
#[test]
fn pending_annotation_edits_overlay_and_save_through_set_props() {
    let bytes = include_bytes!("../tests/fixtures/annotation_highlight.pdf").to_vec();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let original = torcular_content::document_annotations(&editing.document);
    let annotation = original.first().expect("highlight annotation");
    let id = annotation.id.expect("indirect annotation");
    editing.pending_annotation_edits.push(js::AnnotationEdit {
        page: annotation.page.saturating_sub(1),
        id: Some(id),
        rect: None,
        contents: Some("Updated note".to_string()),
        color: Some([1.0, 0.0, 0.0]),
        fill_color: Some([0.2, 0.4, 0.6]),
        flags: Some(4),
        author: Some("Tester".to_string()),
        name: Some("renamed".to_string()),
        subject: Some("Subject".to_string()),
        opacity: Some(0.5),
        border_width: Some(2.0),
        border_style: Some("dashed".to_string()),
        remove: false,
        create: None,
    });
    let visible = editing.annotations_impl(None);
    assert_eq!(visible[0].contents.as_deref(), Some("Updated note"));
    assert_eq!(visible[0].color, Some([1.0, 0.0, 0.0]));
    assert_eq!(visible[0].fill_color, Some([0.2, 0.4, 0.6]));
    assert_eq!(visible[0].flags, 4);
    assert_eq!(visible[0].author.as_deref(), Some("Tester"));
    assert_eq!(visible[0].subject.as_deref(), Some("Subject"));
    assert_eq!(visible[0].opacity, Some(0.5));
    assert_eq!(visible[0].name.as_deref(), Some("renamed"));
    assert_eq!(visible[0].border_width, Some(2.0));
    assert_eq!(visible[0].border_style.as_deref(), Some("dashed"));
    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotation = reloaded
        .annotations_impl(None)
        .into_iter()
        .find(|candidate| candidate.id == Some(id))
        .expect("saved annotation");
    assert_eq!(annotation.contents.as_deref(), Some("Updated note"));
    assert_eq!(annotation.color, Some([1.0, 0.0, 0.0]));
    assert_eq!(annotation.fill_color, Some([0.2, 0.4, 0.6]));
    assert_eq!(annotation.flags, 4);
    assert_eq!(annotation.author.as_deref(), Some("Tester"));
    assert_eq!(annotation.subject.as_deref(), Some("Subject"));
    assert_eq!(annotation.opacity, Some(0.5));
    assert_eq!(annotation.name.as_deref(), Some("renamed"));
    assert_eq!(annotation.border_width, Some(2.0));
    assert_eq!(annotation.border_style.as_deref(), Some("dashed"));
}

#[cfg(feature = "edit")]
#[test]
fn pending_new_annotations_save_through_add_annot() {
    let bytes = include_bytes!("../tests/fixtures/annotation_highlight.pdf").to_vec();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let before = torcular_content::document_annotations(&editing.document).len();
    editing.pending_annotation_edits.push(js::AnnotationEdit {
        create: Some(js::NewAnnotationEdit {
            page: 0,
            subtype: "Text".to_string(),
            rect: [100.0, 100.0, 150.0, 150.0],
            contents: Some("Created note".to_string()),
            author: Some("Tester".to_string()),
            name: Some("CreatedNote".to_string()),
            subject: Some("Subject".to_string()),
            color: Some([0.0, 1.0, 0.0]),
            flags: Some(4),
            ..js::NewAnnotationEdit::default()
        }),
        ..js::AnnotationEdit::default()
    });
    editing.pending_annotation_edits.push(js::AnnotationEdit {
        create: Some(js::NewAnnotationEdit {
            page: 0,
            subtype: "Link".to_string(),
            rect: [20.0, 20.0, 80.0, 40.0],
            uri: Some("https://example.invalid".to_string()),
            flags: Some(4),
            ..js::NewAnnotationEdit::default()
        }),
        ..js::AnnotationEdit::default()
    });
    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = torcular_content::document_annotations(&reloaded.document);
    assert_eq!(annotations.len(), before + 2);
    let note = annotations
        .iter()
        .find(|annotation| annotation.contents.as_deref() == Some("Created note"))
        .expect("created text annotation");
    assert_eq!(note.subtype, "Text");
    assert_eq!(note.author.as_deref(), Some("Tester"));
    assert_eq!(note.name.as_deref(), Some("CreatedNote"));
    assert_eq!(note.subject.as_deref(), Some("Subject"));
    assert_eq!(note.color, Some([0.0, 1.0, 0.0]));
    let link = annotations
        .iter()
        .find(|annotation| annotation.subtype == "Link")
        .expect("created link annotation");
    assert_eq!(link.uri.as_deref(), Some("https://example.invalid"));
}

#[cfg(feature = "edit")]
#[test]
fn pending_annotation_removal_deletes_on_save() {
    let bytes = include_bytes!("../tests/fixtures/annotation_highlight.pdf").to_vec();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let original = torcular_content::document_annotations(&editing.document);
    let id = original
        .first()
        .expect("highlight annotation")
        .id
        .expect("id");
    editing.pending_annotation_edits.push(js::AnnotationEdit {
        page: 0,
        id: Some(id),
        remove: true,
        ..js::AnnotationEdit::default()
    });
    let visible = editing.annotations_impl(None);
    assert!(visible.iter().all(|annotation| annotation.id != Some(id)));
    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let annotations = torcular_content::document_annotations(&reloaded.document);
    assert_eq!(annotations.len(), original.len() - 1);
    assert!(annotations
        .iter()
        .all(|annotation| annotation.id != Some(id)));
}

#[cfg(feature = "edit")]
#[test]
fn script_context_includes_annotations_for_get_annots() {
    let bytes = include_bytes!("../tests/fixtures/annotation_highlight.pdf").to_vec();
    let document = TorcularDocument::open(&bytes).unwrap();
    let annotations = document.action_annotations();
    assert!(!annotations.is_empty());
    assert!(annotations
        .iter()
        .any(|annotation| annotation.subtype == "Highlight"));
    let event = js::FieldEvent::document(js::ActionKind::DocumentEvent, "test");
    for script in [
        "doc.getAnnots(0);",
        "doc.getAnnot(0, 'n1');",
        "doc.getLinks(0);",
        "doc.removeLinks(0);",
        "doc.addAnnot({ page: 0, type: 'Text', rect: [0, 0, 10, 10] });",
        "doc.addLink({ page: 0, rect: [0, 0, 10, 10], URL: 'https://example.invalid' });",
    ] {
        let event = js::FieldEvent::document(js::ActionKind::DocumentEvent, "test");
        let context = document.with_script_context(event, script);
        assert!(context.annotations.is_some(), "{script}");
    }
    let event = js::FieldEvent::document(js::ActionKind::DocumentEvent, "test");
    let without_scripts = document.with_script_context(event, "event.value = 1;");
    assert!(without_scripts.annotations.is_none());
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_web_actions_read_page_words_and_ocgs() {
    let bytes = js_context_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::qjs::QjsProvider::new().unwrap();
    let result = editing
        .run_field_action_with_provider("first", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(
        result.value_string().as_deref(),
        Some("2,Hello,world,1,2,Layer B,true,true")
    );
    assert_eq!(
        result
            .mutations
            .iter()
            .find(|mutation| mutation.name == "first")
            .and_then(|mutation| mutation.annotation_flags),
        Some(36)
    );
    let document_result = editing
        .run_document_action_with_provider("WillSave", &mut provider)
        .unwrap();
    assert_eq!(
        document_result.value_string().as_deref(),
        Some("2,Layer A,true,Layer B,true,true,false,Hello,world,8")
    );
    assert_eq!(
        document_result.ocg_mutations,
        vec![js::OcgStateMutation {
            name: "Layer B".to_string(),
            state: true,
        }]
    );
    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let first = torcular_content::document_form_fields(&reloaded.document)
        .into_iter()
        .find(|field| field.name == "first")
        .unwrap();
    assert_eq!(
        reloaded
            .document
            .get_dictionary(first.object_id.unwrap())
            .unwrap()
            .get(b"F")
            .unwrap()
            .as_i64()
            .unwrap(),
        36
    );
    let catalog = reloaded.document.catalog().unwrap();
    let properties = catalog
        .get_deref(b"OCProperties", &reloaded.document)
        .unwrap()
        .as_dict()
        .unwrap();
    let all = properties
        .get_deref(b"OCGs", &reloaded.document)
        .unwrap()
        .as_array()
        .unwrap();
    let layer_b = all
        .iter()
        .find(|item| {
            item.as_reference().is_ok_and(|id| {
                reloaded
                    .document
                    .get_dictionary(id)
                    .ok()
                    .and_then(|dict| dict.get(b"Name").ok())
                    .and_then(|name| name.as_str().ok())
                    == Some(b"Layer B".as_slice())
            })
        })
        .unwrap()
        .as_reference()
        .unwrap();
    let config = properties
        .get_deref(b"D", &reloaded.document)
        .unwrap()
        .as_dict()
        .unwrap();
    let on: Vec<_> = config
        .get_deref(b"ON", &reloaded.document)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item.as_reference().ok())
        .collect();
    assert!(on.contains(&layer_b));
    assert!(config.get_deref(b"OFF", &reloaded.document).is_err());
}

#[cfg(feature = "edit")]
#[test]
fn document_and_page_actions_are_explicit_and_update_pending_state() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    // Opening never executes scripts.
    let first_value = |document: &TorcularDocument| {
        document
            .collected_form_fields()
            .into_iter()
            .find(|field| field.name == "first")
            .and_then(|field| field.value)
            .unwrap_or_default()
    };
    assert_eq!(first_value(&editing), "alpha");
    let actions = editing.document_actions_impl();
    assert!(actions
        .open
        .as_deref()
        .is_some_and(|script| script.contains("opened")));
    assert!(actions
        .events
        .get("WS")
        .is_some_and(|script| script.contains("saved")));
    let page_actions = actions.pages.get(&1).expect("page 1 /AA");
    assert!(page_actions
        .open
        .as_deref()
        .is_some_and(|script| script.contains("page-open")));
    assert!(page_actions
        .close
        .as_deref()
        .is_some_and(|script| script.contains("page-close")));

    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::OpenAction);
        assert!(
            request.code.contains("name: \"OpenAction\""),
            "{}",
            request.code
        );
        assert!(request.code.contains("type: \"Doc\""), "{}", request.code);
        assert!(
            request.code.contains("event.target = doc;"),
            "{}",
            request.code
        );
        assert!(request
            .code
            .contains("this.getField(\"first\").value = \"opened\";"));
        assert!(request
            .code
            .contains("__fields[\"rich\"].rich_text = \"<p>plain</p>\";"));
        assert!(request.code.contains(
            "__fields[\"choice\"].items = [{ displayValue: \"Alpha\", exportValue: \"a\" }, { displayValue: \"Beta\", exportValue: \"b\" }];"
        ));
        assert!(request
            .code
            .contains("__fields[\"check\"].export_values = [\"Yes\"];"));
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"opened\",\"updates\":[{\"name\":\"first\",\"value\":\"opened\"}],\"alerts\":[\"open\"]}"
                .to_string(),
        ))
    });
    let result = editing
        .run_document_action_with_provider("open", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("opened"));
    assert_eq!(result.update_string("first").as_deref(), Some("opened"));
    assert_eq!(result.alerts, ["open"]);
    assert_eq!(first_value(&editing), "opened");

    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::DocumentEvent);
        assert!(
            request.code.contains("name: \"WillSave\""),
            "{}",
            request.code
        );
        assert!(request.code.contains("type: \"Doc\""), "{}", request.code);
        assert!(request
            .code
            .contains("this.getField(\"first\").value = \"saved\";"));
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":null,\"updates\":[{\"name\":\"first\",\"value\":\"saved\"}],\"alerts\":[]}"
                .to_string(),
        ))
    });
    let result = editing
        .run_document_action_with_provider("WillSave", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(first_value(&editing), "saved");

    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::PageOpen);
        assert!(
            request.code.contains("name: \"PageOpen\""),
            "{}",
            request.code
        );
        assert!(request.code.contains("type: \"Page\""), "{}", request.code);
        assert!(
            request.code.contains("event.target = page;"),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("var page = { pageNum: 0 };"),
            "{}",
            request.code
        );
        assert!(request
            .code
            .contains("this.getField(\"first\").value = \"page-open\";"));
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":null,\"updates\":[{\"name\":\"first\",\"value\":\"page-open\"}],\"alerts\":[]}"
                .to_string(),
        ))
    });
    editing
        .run_page_action_with_provider(1, "PageOpen", &mut provider)
        .unwrap();
    assert_eq!(first_value(&editing), "page-open");

    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::PageClose);
        assert!(
            request.code.contains("name: \"PageClose\""),
            "{}",
            request.code
        );
        assert!(request
            .code
            .contains("this.getField(\"first\").value = \"page-close\";"));
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":null,\"updates\":[{\"name\":\"first\",\"value\":\"page-close\"}],\"alerts\":[]}"
                .to_string(),
        ))
    });
    editing
        .run_page_action_with_provider(1, "close", &mut provider)
        .unwrap();
    assert_eq!(first_value(&editing), "page-close");

    assert!(editing.document_action_event("bogus").is_err());
    assert!(editing.page_action_script(0, "open").is_err());
    let empty = TorcularDocument::open_for_editing(&sample_pdf()).unwrap();
    assert!(empty.document_actions_impl().is_empty());
}

#[cfg(feature = "edit")]
#[test]
fn field_action_context_exposes_rich_choice_button_and_default_metadata() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        assert!(request
            .code
            .contains("__fields[\"rich\"].rich_text = \"<p>plain</p>\";"));
        assert!(request
            .code
            .contains("__fields[\"rich\"].flags = 33554432;"));
        assert!(request
            .code
            .contains("__fields[\"rich\"].default_value = \"plain\";"));
        assert!(request
            .code
            .contains("__fields[\"rich\"].has_default = true;"));
        assert!(request.code.contains("__fields[\"rich\"].max_len = 12;"));
        assert!(request.code.contains("__fields[\"rich\"].alignment = 1;"));
        assert!(request
            .code
            .contains("__fields[\"rich\"].default_appearance = \"/Helv 10 Tf 0 g\";"));
        assert!(request
            .code
            .contains("__fields[\"check\"].widgets = [{ page: 0, rect: [50, 100, 80, 130], export_value: \"Yes\" }];"));
        assert!(request
            .code
            .contains("var __doc_meta = { title: \"Action Doc\", author: \"Tester\""));
        assert!(request
            .code
            .contains("__fields[\"choice\"].selected_indices = [1];"));
        assert!(request
            .code
            .contains("__fields[\"check\"].export_values = [\"Yes\"];"));
        assert!(request.code.contains("richValue: [\"<p>plain</p>\"]"));
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"plain!\",\"updates\":[],\"alerts\":[]}".to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("plain!"));
    let fields = editing.collected_form_fields();
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "rich")
            .and_then(|field| field.value.as_deref()),
        Some("plain!")
    );
}

/// Four text fields with a `/CO` calculation chain, validate and format
/// actions: `base -> sum -> double -> reject`.
fn calculation_chain_pdf() -> Vec<u8> {
    fn pdf_str(text: &str) -> Object {
        Object::String(text.as_bytes().to_vec().into(), StringFormat::Literal)
    }
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
    let action = |document: &mut LopdfDocument, script: &str| {
        document.add_object(dictionary! {
            "S" => "JavaScript",
            "JS" => pdf_str(script),
        })
    };
    let base_validate = action(&mut document, "event.value = event.value + '';");
    let sum_calculate = action(
        &mut document,
        "event.value = Number(getField(\"base\").value) + 1;",
    );
    let double_calculate = action(
        &mut document,
        "event.value = Number(getField(\"sum\").value) * 2;",
    );
    let double_validate = action(
        &mut document,
        "if (/^[0-9]+$/.test(event.value)) { event.value = event.value + '.0'; } else { event.rc = false; }",
    );
    let double_format = action(&mut document, "event.value = '[' + event.value + ']';");
    let reject_calculate = action(&mut document, "event.value = 'bad';");
    let reject_validate = action(&mut document, "event.rc = false;");

    let mut field_ids = Vec::new();
    let mut sum_id = None;
    let mut double_id = None;
    let mut reject_id = None;
    for (index, (name, value, actions)) in [
        (
            "base",
            "1",
            dictionary! { "V" => Object::Reference(base_validate) },
        ),
        (
            "sum",
            "0",
            dictionary! { "C" => Object::Reference(sum_calculate) },
        ),
        (
            "double",
            "0",
            dictionary! {
                "C" => Object::Reference(double_calculate),
                "V" => Object::Reference(double_validate),
                "F" => Object::Reference(double_format),
            },
        ),
        (
            "reject",
            "keep",
            dictionary! {
                "C" => Object::Reference(reject_calculate),
                "V" => Object::Reference(reject_validate),
            },
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let field_id = document.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => pdf_str(name),
            "V" => pdf_str(value),
            "Rect" => vec![
                Object::Integer(50),
                Object::Integer(220 - 40 * index as i64),
                Object::Integer(250),
                Object::Integer(240 - 40 * index as i64),
            ],
            "P" => Object::Reference(page_id),
            "AA" => Object::Dictionary(actions),
        });
        match name {
            "sum" => sum_id = Some(field_id),
            "double" => double_id = Some(field_id),
            "reject" => reject_id = Some(field_id),
            _ => {}
        }
        field_ids.push(Object::Reference(field_id));
    }
    let order: Vec<Object> = [sum_id, double_id, reject_id]
        .into_iter()
        .flatten()
        .map(|id| Object::Reference(id))
        .collect();
    let acroform_id = document.add_object(dictionary! {
        "Fields" => field_ids.clone(),
        "CO" => Object::Array(order),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "MediaBox" => vec![0.into(), 0.into(), 400.into(), 300.into()],
            "Annots" => field_ids,
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// One text field whose validate action is `script`.
fn single_validate_form_pdf(script: &str) -> Vec<u8> {
    fn pdf_str(text: &str) -> Object {
        Object::String(text.as_bytes().to_vec().into(), StringFormat::Literal)
    }
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 200 200 re S".to_vec()));
    let validate = document.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => pdf_str(script),
    });
    let field_id = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Tx",
        "T" => pdf_str("slow"),
        "V" => pdf_str("value"),
        "Rect" => vec![0.into(), 0.into(), 100.into(), 20.into()],
        "P" => Object::Reference(page_id),
        "AA" => dictionary! { "V" => Object::Reference(validate) },
    });
    let fields = vec![Object::Reference(field_id)];
    let acroform_id = document.add_object(dictionary! {
        "Fields" => fields.clone(),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Annots" => fields,
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(feature = "edit")]
#[test]
fn calculation_chain_runs_in_co_order_validate_format_and_pending_state() {
    let bytes = calculation_chain_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut calls: Vec<(js::ActionKind, String)> = Vec::new();
    let envelope = |value: &str| {
        js::JsValue::String(format!(
            "TJS1:{{\"rc\":true,\"value\":\"{value}\",\"updates\":[],\"alerts\":[]}}"
        ))
    };
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        calls.push((request.action, request.field_name.to_string()));
        match (request.action, request.field_name) {
            (js::ActionKind::Validate, "base") => Ok(envelope("5")),
            (js::ActionKind::Calculate, "sum") => {
                assert!(
                    request.code.contains("__fields[\"base\"] = { value: \"5\""),
                    "{}",
                    request.code
                );
                Ok(envelope("6"))
            }
            (js::ActionKind::Calculate, "double") => {
                assert!(
                    request.code.contains("__fields[\"sum\"] = { value: \"6\""),
                    "{}",
                    request.code
                );
                Ok(envelope("12"))
            }
            (js::ActionKind::Validate, "double") => Ok(envelope("12.0")),
            (js::ActionKind::Format, "double") => Ok(envelope("[12.0]")),
            (js::ActionKind::Calculate, "reject") => Ok(envelope("bad")),
            (js::ActionKind::Validate, "reject") => Ok(js::JsValue::String(
                "TJS1:{\"rc\":false,\"value\":\"bad\",\"updates\":[],\"alerts\":[]}".to_string(),
            )),
            other => panic!("unexpected action {other:?}"),
        }
    });
    let result = editing
        .run_field_action_with_provider("base", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("5"));
    let fields = editing.collected_form_fields();
    let value_of = |name: &str| {
        fields
            .iter()
            .find(|field| field.name == name)
            .and_then(|field| field.value.clone())
            .unwrap_or_default()
    };
    assert_eq!(value_of("base"), "5");
    assert_eq!(value_of("sum"), "6");
    assert_eq!(value_of("double"), "12.0");
    assert_eq!(value_of("reject"), "keep");
    assert_eq!(
        calls,
        vec![
            (js::ActionKind::Validate, "base".to_string()),
            (js::ActionKind::Calculate, "sum".to_string()),
            (js::ActionKind::Calculate, "double".to_string()),
            (js::ActionKind::Validate, "double".to_string()),
            (js::ActionKind::Format, "double".to_string()),
            (js::ActionKind::Calculate, "reject".to_string()),
            (js::ActionKind::Validate, "reject".to_string()),
        ]
    );
}

#[cfg(feature = "edit")]
#[test]
fn calculation_chain_with_provider_reports_validate_rejection_and_format() {
    let bytes = calculation_chain_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let envelope = |value: &str| {
        js::JsValue::String(format!(
            "TJS1:{{\"rc\":true,\"value\":\"{value}\",\"updates\":[],\"alerts\":[]}}"
        ))
    };
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        match (request.action, request.field_name) {
            (js::ActionKind::Calculate, "sum") => Ok(envelope("2")),
            (js::ActionKind::Calculate, "double") => Ok(envelope("4")),
            (js::ActionKind::Validate, "double") => Ok(envelope("4.0")),
            (js::ActionKind::Format, "double") => Ok(envelope("[4.0]")),
            (js::ActionKind::Calculate, "reject") => Ok(envelope("bad")),
            (js::ActionKind::Validate, "reject") => Ok(js::JsValue::String(
                "TJS1:{\"rc\":false,\"value\":\"bad\",\"updates\":[],\"alerts\":[]}".to_string(),
            )),
            other => panic!("unexpected action {other:?}"),
        }
    });
    let outcomes = editing
        .run_calculation_chain_with_provider("", false, &mut provider)
        .unwrap();
    assert_eq!(outcomes.len(), 3);
    assert_eq!(outcomes[0].name, "sum");
    assert!(outcomes[0].accepted);
    assert_eq!(outcomes[0].value.as_deref(), Some("2"));
    assert_eq!(outcomes[0].formatted, None);
    assert_eq!(outcomes[1].name, "double");
    assert!(outcomes[1].accepted);
    assert_eq!(outcomes[1].value.as_deref(), Some("4.0"));
    assert_eq!(outcomes[1].formatted.as_deref(), Some("[4.0]"));
    assert_eq!(outcomes[2].name, "reject");
    assert!(!outcomes[2].accepted);
    assert_eq!(outcomes[2].value.as_deref(), Some("keep"));
    let fields = editing.collected_form_fields();
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "double")
            .and_then(|field| field.value.as_deref()),
        Some("4.0")
    );
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "reject")
            .and_then(|field| field.value.as_deref()),
        Some("keep")
    );
}

#[cfg(feature = "edit")]
#[test]
fn rejected_keystroke_discards_pending_updates_and_value() {
    let bytes = action_form_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Keystroke);
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":false,\"value\":\"bad\",\"updates\":[{\"name\":\"first\",\"value\":\"nope\"}],\"alerts\":[\"rejected\"]}"
                .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("second", "keystroke", &mut provider)
        .unwrap();
    assert!(!result.accepted);
    let fields = editing.collected_form_fields();
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "first")
            .and_then(|field| field.value.as_deref()),
        Some("alpha")
    );
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "second")
            .and_then(|field| field.value.as_deref()),
        Some("beta")
    );
}

#[cfg(feature = "edit")]
#[test]
fn document_actions_include_did_print_and_expose_document_metadata() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let actions = editing.document_actions_impl();
    assert!(actions
        .events
        .get("DP")
        .is_some_and(|script| script.contains("launchURL")));
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::DocumentEvent);
        assert!(
            request.code.contains("name: \"DidPrint\""),
            "{}",
            request.code
        );
        assert!(request.code.contains("type: \"Doc\""), "{}", request.code);
        assert!(
            request
                .code
                .contains("var __doc_meta = { title: \"Action Doc\", author: \"Tester\", subject: \"Subject\", keywords: \"\", creator: \"TorcularTest\", producer: \"Producer\""),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("title: __doc_meta.title"),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("rich.richValue = [\"<b>dp</b>\"]"),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("doc.calculateNow()"),
            "{}",
            request.code
        );
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":null,\"updates\":[{\"name\":\"first\",\"value\":\"printed\"}],\"alerts\":[],\"effects\":[{\"kind\":\"launchURL\",\"target\":\"https://example.test/print\",\"detail\":null}],\"calculateNow\":true}"
                .to_string(),
        ))
    });
    let result = editing
        .run_document_action_with_provider("DidPrint", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert!(result.calculate_now);
    assert_eq!(result.effects.len(), 1);
    assert_eq!(result.effects[0].kind, "launchURL");
    assert_eq!(
        result.effects[0].target.as_deref(),
        Some("https://example.test/print")
    );
    let fields = editing.collected_form_fields();
    assert_eq!(
        fields
            .iter()
            .find(|field| field.name == "first")
            .and_then(|field| field.value.as_deref()),
        Some("printed")
    );
}

#[cfg(feature = "edit")]
#[test]
fn rich_text_keystroke_context_includes_rich_change_segments() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Keystroke);
        assert!(
            request.code.contains("name: \"Keystroke\""),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("richChange: [\"x\"]"),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("richChangeEx: [\"x\"]"),
            "{}",
            request.code
        );
        assert!(
            request.code.contains("richValue: [\"<p>plain</p>\"]"),
            "{}",
            request.code
        );
        Ok(js::JsValue::String(
            "TJS1:{\"rc\":true,\"value\":\"plain\",\"updates\":[],\"alerts\":[]}".to_string(),
        ))
    });
    let result = editing
        .run_field_keystroke_with_provider("rich", "x", 2, 2, &mut provider)
        .unwrap();
    assert!(result.accepted);
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_web_actions_execute_effects_widgets_rich_text_and_surface_errors() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::qjs::QjsProvider::new().unwrap();
    let result = editing
        .run_document_action_with_provider("DidPrint", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert!(result.calculate_now);
    assert_eq!(result.effects.len(), 1);
    assert_eq!(result.effects[0].kind, "launchURL");
    assert_eq!(
        result.effects[0].target.as_deref(),
        Some("https://example.test/print")
    );
    let fields = editing.collected_form_fields();
    let value_of = |name: &str| {
        fields
            .iter()
            .find(|field| field.name == name)
            .and_then(|field| field.value.clone())
            .unwrap_or_default()
    };
    assert_eq!(value_of("check"), "Yes");
    assert_eq!(value_of("first"), "printed");
    assert_eq!(value_of("rich"), "dp");
    assert_eq!(value_of("choice"), "y");
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.rich_text.as_deref(), Some("<b>dp</b>"));
    assert_eq!(rich.max_len, Some(15));
    assert_eq!(rich.alignment, Some(2));
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["x", "y"]);
    assert_eq!(choice.option_labels, ["Ex", "Why"]);
    assert_eq!(choice.selected_indices, vec![1]);

    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("dp!"));
    assert_eq!(
        editing
            .collected_form_fields()
            .iter()
            .find(|field| field.name == "rich")
            .and_then(|field| field.value.as_deref()),
        Some("dp!")
    );

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.value.as_deref(), Some("dp!"));
    assert_eq!(rich.rich_text.as_deref(), Some("<b>dp</b>"));
    assert_eq!(rich.max_len, Some(15));
    assert_eq!(rich.alignment, Some(2));
    assert_eq!(rich.flags & (1 << 25), 0);
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["x", "y"]);
    assert_eq!(choice.option_labels, ["Ex", "Why"]);
    assert_eq!(choice.selected_indices, vec![1]);
    assert_eq!(choice.value.as_deref(), Some("y"));
    let check = fields.iter().find(|field| field.name == "check").unwrap();
    assert_eq!(check.value.as_deref(), Some("Yes"));
    let check_id = check.object_id.unwrap();
    let check_dict = reloaded.document.get_dictionary(check_id).unwrap();
    let mk = check_dict.get(b"MK").unwrap().as_dict().unwrap();
    assert_eq!(mk.get(b"CA").unwrap().as_str().unwrap(), b"Go".as_slice());
    let background = mk.get(b"BG").unwrap().as_array().unwrap();
    assert_eq!(background[0].as_float().unwrap(), 0.75);

    let looping = single_validate_form_pdf("while (true) {}");
    let mut slow = TorcularDocument::open_for_editing(&looping).unwrap();
    let mut limited = js::qjs::QjsProvider::with_limits(js::qjs::QjsLimits {
        timeout: std::time::Duration::from_millis(30),
        ..js::qjs::QjsLimits::default()
    })
    .unwrap();
    let error = slow
        .run_field_action_with_provider("slow", "validate", &mut limited)
        .unwrap_err();
    assert!(error.contains("timed out"), "{error}");

    let throwing = single_validate_form_pdf("throw 'boom';");
    let mut bad = TorcularDocument::open_for_editing(&throwing).unwrap();
    let error = bad
        .run_field_action_with_provider("slow", "validate", &mut provider)
        .unwrap_err();
    assert!(error.contains("boom"), "{error}");
}

#[cfg(feature = "edit")]
#[test]
fn action_property_mutations_queue_apply_to_xfdf_and_save() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":"new","updates":[],"alerts":[],"mutations":[
                {"name":"rich","rich_value":["<b>new</b>"]},
                {"name":"choice","items":[{"export":"x","display":"Ex"},{"export":"y","display":"Why"}],"selected_indices":[1]},
                {"name":"check","export_values":["On"],"flags":0,"captions":[{"face":0,"value":"Press"}],"widgets":[{"index":0,"caption":"Go","color":[1,0,0],"background":[0.9,0.9,0.9]}]}
            ]}"#
            .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    let fields = editing.collected_form_fields();
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.value.as_deref(), Some("new"));
    assert_eq!(rich.rich_text.as_deref(), Some("<b>new</b>"));
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["x", "y"]);
    assert_eq!(choice.option_labels, ["Ex", "Why"]);
    assert_eq!(choice.selected_indices, vec![1]);
    assert_eq!(choice.value.as_deref(), Some("y"));
    let check = fields.iter().find(|field| field.name == "check").unwrap();
    assert_eq!(check.options, ["On"]);
    let xml = editing.export_xfdf().unwrap();
    assert!(xml.contains("<value>new</value>"), "{xml}");
    assert!(xml.contains("<value>y</value>"), "{xml}");

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.value.as_deref(), Some("new"));
    assert_eq!(rich.rich_text.as_deref(), Some("<b>new</b>"));
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["x", "y"]);
    assert_eq!(choice.option_labels, ["Ex", "Why"]);
    assert_eq!(choice.selected_indices, vec![1]);
    assert_eq!(choice.value.as_deref(), Some("y"));
    let check = fields.iter().find(|field| field.name == "check").unwrap();
    assert_eq!(check.options, ["On"]);
    let check_id = check.object_id.unwrap();
    let check_dict = reloaded.document.get_dictionary(check_id).unwrap();
    let mk = check_dict.get(b"MK").unwrap().as_dict().unwrap();
    assert_eq!(mk.get(b"CA").unwrap().as_str().unwrap(), b"Go".as_slice());
    assert!(mk.get(b"C").is_ok());
    assert!(mk.get(b"BG").is_ok());
}

#[cfg(feature = "edit")]
#[test]
fn rejected_validate_discards_property_mutations() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|_request: &js::JsRequest<'_>| {
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":false,"value":"bad","updates":[{"name":"first","value":"nope"}],"alerts":["rejected"],"mutations":[
                {"name":"rich","rich_value":["<b>bad</b>"],"flags":1},
                {"name":"choice","items":[{"export":"z","display":"Zed"}],"selected_indices":[0]}
            ]}"#
            .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(!result.accepted);
    assert!(editing.pending_form_values.is_empty());
    assert!(editing.pending_form_mutations.is_empty());
    let fields = editing.collected_form_fields();
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.value.as_deref(), Some("plain"));
    assert_eq!(rich.rich_text.as_deref(), Some("<p>plain</p>"));
    assert_eq!(rich.flags & 1, 0);
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["a", "b"]);
    assert_eq!(choice.selected_indices, vec![1]);
}

#[cfg(feature = "edit")]
#[test]
fn page_action_property_mutations_queue_and_persist() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::PageOpen);
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[],"alerts":[],"mutations":[
                {"name":"choice","items":[{"export":"x","display":"Ex"},{"export":"y","display":"Why"}],"selected_indices":[0]}
            ]}"#
            .to_string(),
        ))
    });
    editing
        .run_page_action_with_provider(1, "PageOpen", &mut provider)
        .unwrap();
    let fields = editing.collected_form_fields();
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["x", "y"]);
    assert_eq!(choice.option_labels, ["Ex", "Why"]);
    assert_eq!(choice.selected_indices, vec![0]);
    assert_eq!(choice.value.as_deref(), Some("x"));
    assert!(editing.export_xfdf().unwrap().contains("<value>x</value>"));

    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert_eq!(choice.options, ["x", "y"]);
    assert_eq!(choice.option_labels, ["Ex", "Why"]);
    assert_eq!(choice.selected_indices, vec![0]);
    assert_eq!(choice.value.as_deref(), Some("x"));
}

#[cfg(feature = "edit")]
#[test]
fn multi_select_choice_mutation_persists_multiple_values() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|_request: &js::JsRequest<'_>| {
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[],"alerts":[],"mutations":[
                {"name":"choice","flags":2097152,"items":[{"export":"x","display":"Ex"},{"export":"y","display":"Why"},{"export":"z","display":"Zed"}],"selected_indices":[0,2]}
            ]}"#
            .to_string(),
        ))
    });
    editing
        .run_document_action_with_provider("DidPrint", &mut provider)
        .unwrap();
    let fields = editing.collected_form_fields();
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert!(choice.choice_is_multi);
    assert_eq!(choice.selected_indices, vec![0, 2]);
    assert_eq!(choice.value.as_deref(), Some("x, z"));
    assert!(editing.export_xfdf().unwrap().contains("<value>x</value>"));
    assert!(editing.export_xfdf().unwrap().contains("<value>z</value>"));

    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let choice = fields.iter().find(|field| field.name == "choice").unwrap();
    assert!(choice.choice_is_multi);
    assert_eq!(choice.selected_indices, vec![0, 2]);
    assert_eq!(choice.value.as_deref(), Some("x, z"));
}

#[cfg(feature = "edit")]
#[test]
fn rejected_validate_rolls_back_target_field_mutations_in_calculation_chain() {
    let bytes = calculation_chain_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        let envelope = |value: &str, mutations: &str| {
            Ok(js::JsValue::String(format!(
                "TJS1:{{\"rc\":true,\"value\":\"{value}\",\"updates\":[],\"alerts\":[],\"mutations\":[{mutations}]}}"
            )))
        };
        match (request.action, request.field_name) {
            (js::ActionKind::Calculate, "sum") => envelope("6", r#"{"name":"sum","max_len":12}"#),
            (js::ActionKind::Calculate, "double") => envelope(
                "12",
                r#"{"name":"double","rich_value":["<b>x</b>"]}"#,
            ),
            (js::ActionKind::Validate, "double") => envelope("12.0", ""),
            (js::ActionKind::Format, "double") => envelope("[12.0]", ""),
            (js::ActionKind::Calculate, "reject") => envelope(
                "bad",
                r#"{"name":"reject","rich_value":["<b>bad</b>"],"flags":1}"#,
            ),
            (js::ActionKind::Validate, "reject") => Ok(js::JsValue::String(
                r#"TJS1:{"rc":false,"value":"bad","updates":[],"alerts":[],"mutations":[{"name":"reject","max_len":99}]}"#
                    .to_string(),
            )),
            other => panic!("unexpected action {other:?}"),
        }
    });
    let outcomes = editing
        .run_calculation_chain_with_provider("", false, &mut provider)
        .unwrap();
    assert_eq!(outcomes.len(), 3);
    assert!(!outcomes[2].accepted);
    assert!(!editing.pending_form_mutations.contains_key("reject"));
    let fields = editing.collected_form_fields();
    let sum = fields.iter().find(|field| field.name == "sum").unwrap();
    assert_eq!(sum.max_len, Some(12));
    let double = fields.iter().find(|field| field.name == "double").unwrap();
    assert_eq!(double.value.as_deref(), Some("12.0"));
    assert_eq!(double.rich_text.as_deref(), Some("<b>x</b>"));
    let reject = fields.iter().find(|field| field.name == "reject").unwrap();
    assert_eq!(reject.value.as_deref(), Some("keep"));
    assert_eq!(reject.rich_text, None);
    assert_eq!(reject.flags & 1, 0);
    assert_eq!(reject.max_len, None);

    let saved = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let double = fields.iter().find(|field| field.name == "double").unwrap();
    assert_eq!(double.value.as_deref(), Some("12.0"));
    assert_eq!(double.rich_text.as_deref(), Some("<b>x</b>"));
    let reject = fields.iter().find(|field| field.name == "reject").unwrap();
    assert_eq!(reject.value.as_deref(), Some("keep"));
    assert_eq!(reject.rich_text, None);
}

#[test]
fn host_provider_errors_map_to_timeout_compile_memory_and_runtime() {
    assert_eq!(
        classify_host_js_error(Some("TimeoutError"), "deadline exceeded".to_string()),
        js::JsError::Timeout
    );
    assert_eq!(
        classify_host_js_error(None, "JavaScript evaluation timed out".to_string()),
        js::JsError::Timeout
    );
    assert_eq!(
        classify_host_js_error(Some("SyntaxError"), "unexpected token".to_string()),
        js::JsError::Compile("unexpected token".to_string())
    );
    assert_eq!(
        classify_host_js_error(Some("QuotaExceededError"), "allocation failed".to_string()),
        js::JsError::MemoryLimit
    );
    assert_eq!(
        classify_host_js_error(Some("Error"), "boom".to_string()),
        js::JsError::Runtime("boom".to_string())
    );
    assert_eq!(js::JsError::Timeout.kind(), "timeout");
    assert_eq!(js::JsError::MemoryLimit.kind(), "memory_limit");
}

/// One read-only text widget whose validate action is `script`.
fn readonly_validate_form_pdf(script: &str) -> Vec<u8> {
    fn pdf_str(text: &str) -> Object {
        Object::String(text.as_bytes().to_vec().into(), StringFormat::Literal)
    }
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let page_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, b"0 0 200 200 re S".to_vec()));
    let validate = document.add_object(dictionary! {
        "S" => "JavaScript",
        "JS" => pdf_str(script),
    });
    let field_id = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Tx",
        "T" => pdf_str("locked"),
        "V" => pdf_str("value"),
        "Ff" => Object::Integer(1),
        "Rect" => vec![0.into(), 0.into(), 100.into(), 20.into()],
        "P" => Object::Reference(page_id),
        "AA" => dictionary! { "V" => Object::Reference(validate) },
    });
    let fields = vec![Object::Reference(field_id)];
    let acroform_id = document.add_object(dictionary! {
        "Fields" => fields.clone(),
    });
    document.objects.insert(
        page_id,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Contents" => Object::Reference(content_id),
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Annots" => fields,
        }),
    );
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
        "AcroForm" => Object::Reference(acroform_id),
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

fn resolved_object<'a>(document: &'a LopdfDocument, object: &'a Object) -> &'a Object {
    let mut current = object;
    for _ in 0..8 {
        match current {
            Object::Reference(id) => current = document.get_object(*id).unwrap(),
            _ => return current,
        }
    }
    panic!("object reference chain is too deep");
}

fn saved_field_dict<'a>(
    document: &'a LopdfDocument,
    name: &str,
) -> &'a torcular_syntax::lopdf::Dictionary {
    let fields = torcular_content::document_form_fields(document);
    let field = fields
        .iter()
        .find(|field| field.name == name)
        .expect("field");
    document
        .get_dictionary(field.object_id.expect("indirect field"))
        .unwrap()
}

#[cfg(feature = "edit")]
#[test]
fn event_rich_value_mutation_queues_derives_value_and_saves() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[],"alerts":[],"mutations":[
                {"name":"rich","rich_value":["<b>event</b>"]}
            ]}"#
            .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    let fields = editing.collected_form_fields();
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.value.as_deref(), Some("event"));
    assert_eq!(rich.rich_text.as_deref(), Some("<b>event</b>"));
    let xml = editing.export_xfdf().unwrap();
    assert!(xml.contains("<value>event</value>"), "{xml}");

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let dict = saved_field_dict(&reloaded.document, "rich");
    assert_eq!(
        dict.get(b"RV").unwrap().as_str().unwrap(),
        b"<b>event</b>".as_slice()
    );
    assert_eq!(
        dict.get(b"V").unwrap().as_str().unwrap(),
        b"event".as_slice()
    );

    let saved_full = editing.save_with_values_impl(&[], false, false).unwrap();
    let reloaded = TorcularDocument::open(&saved_full).unwrap();
    let fields = torcular_content::document_form_fields(&reloaded.document);
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    assert_eq!(rich.value.as_deref(), Some("event"));
    assert_eq!(rich.rich_text.as_deref(), Some("<b>event</b>"));
}

#[cfg(feature = "edit")]
#[test]
fn widget_geometry_and_rotation_mutations_queue_pending_state_and_save() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[],"alerts":[],"mutations":[
                {"name":"rich","widgets":[{"index":0,"rect":[20,40,220,90],"rotation":90}]},
                {"name":"check","widgets":[{"index":0,"rect":[40,30,10,10],"rotation":270}]}
            ]}"#
            .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    let mutation = editing.pending_form_mutations.get("rich").unwrap();
    assert_eq!(mutation.widgets[0].rect, Some([20.0, 40.0, 220.0, 90.0]));
    assert_eq!(mutation.widgets[0].rotation, Some(90));
    let check_mutation = editing.pending_form_mutations.get("check").unwrap();
    assert_eq!(
        check_mutation.widgets[0].rect,
        Some([40.0, 30.0, 10.0, 10.0])
    );
    assert_eq!(check_mutation.widgets[0].rotation, Some(270));

    let fields = editing.collected_form_fields();
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    let rich_rect = rich.widgets[0].rect.unwrap();
    assert_eq!(
        (
            rich_rect.left as f64 / 1_000_000.0,
            rich_rect.bottom as f64 / 1_000_000.0,
            rich_rect.right as f64 / 1_000_000.0,
            rich_rect.top as f64 / 1_000_000.0,
        ),
        (20.0, 40.0, 220.0, 90.0)
    );
    let check = fields.iter().find(|field| field.name == "check").unwrap();
    let check_rect = check.widgets[0].rect.unwrap();
    assert_eq!(
        (
            check_rect.left as f64 / 1_000_000.0,
            check_rect.bottom as f64 / 1_000_000.0,
            check_rect.right as f64 / 1_000_000.0,
            check_rect.top as f64 / 1_000_000.0,
        ),
        (10.0, 10.0, 40.0, 30.0)
    );

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let rich_dict = saved_field_dict(&reloaded.document, "rich");
    let mk = rich_dict.get(b"MK").unwrap().as_dict().unwrap();
    assert_eq!(mk.get(b"R").unwrap().as_i64().unwrap(), 90);
    let rect = rich_dict.get(b"Rect").unwrap().as_array().unwrap();
    assert_eq!(rect[0].as_float().unwrap(), 20.0);
    assert_eq!(rect[2].as_float().unwrap(), 220.0);
    let ap = rich_dict.get(b"AP").unwrap().as_dict().unwrap();
    let normal_id = ap.get(b"N").unwrap().as_reference().unwrap();
    let normal = reloaded
        .document
        .get_object(normal_id)
        .unwrap()
        .as_stream()
        .unwrap();
    let bbox = normal.dict.get(b"BBox").unwrap().as_array().unwrap();
    assert_eq!(bbox[2].as_float().unwrap(), 200.0);
    assert_eq!(bbox[3].as_float().unwrap(), 50.0);
    let content = String::from_utf8_lossy(&normal.get_plain_content().unwrap()).into_owned();
    assert!(content.contains("0 1 -1 0 200.00 0 cm"), "{content}");

    let check_dict = saved_field_dict(&reloaded.document, "check");
    let check_mk = check_dict.get(b"MK").unwrap().as_dict().unwrap();
    assert_eq!(check_mk.get(b"R").unwrap().as_i64().unwrap(), 270);
    let check_rect = check_dict.get(b"Rect").unwrap().as_array().unwrap();
    assert_eq!(check_rect[2].as_float().unwrap(), 40.0);
    assert_eq!(check_rect[3].as_float().unwrap(), 30.0);
    let check_ap = check_dict.get(b"AP").unwrap().as_dict().unwrap();
    let check_rollover = resolved_object(&reloaded.document, check_ap.get(b"R").unwrap())
        .as_stream()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&check_rollover.get_plain_content().unwrap()),
        "0 g 0 0 30 30 re S"
    );
    let check_normal = resolved_object(&reloaded.document, check_ap.get(b"N").unwrap())
        .as_dict()
        .unwrap();
    let state_names: Vec<Vec<u8>> = check_normal.iter().map(|(name, _)| name.to_vec()).collect();
    assert_eq!(
        state_names,
        vec![b"Off".to_vec(), b"Yes".to_vec()],
        "checkbox state names must be preserved"
    );
    for (state, old_content) in [
        (b"Off".as_slice(), "1 g 0 0 30 30 re f"),
        (b"Yes".as_slice(), "0 g 0 0 30 30 re f"),
    ] {
        let stream = resolved_object(&reloaded.document, check_normal.get(state).unwrap())
            .as_stream()
            .unwrap();
        let bbox = stream.dict.get(b"BBox").unwrap().as_array().unwrap();
        assert_eq!(bbox[2].as_float().unwrap(), 30.0);
        assert_eq!(bbox[3].as_float().unwrap(), 20.0);
        let content = String::from_utf8_lossy(&stream.get_plain_content().unwrap()).into_owned();
        assert!(content.contains("0 -1 1 0 0 20.00 cm"), "{content}");
        assert!(content.contains(old_content), "{content}");
    }

    let full = editing.save_with_values_impl(&[], false, false).unwrap();
    assert!(!full.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&full).unwrap();
    let rich_dict = saved_field_dict(&reloaded.document, "rich");
    assert_eq!(
        rich_dict
            .get(b"MK")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"R")
            .unwrap()
            .as_i64()
            .unwrap(),
        90
    );
}

#[cfg(feature = "edit")]
#[test]
fn rejected_validate_rolls_back_geometry_rotation_and_icon_mutations() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|_request: &js::JsRequest<'_>| {
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":false,"value":"bad","updates":[],"alerts":["no"],"mutations":[
                {"name":"rich","widgets":[{"index":0,"rect":[1,2,3,4],"rotation":90}],
                 "icon_artworks":[{"face":0,"bytes":[255,0,0],"format":"raw-rgb","width":1,"height":1}]},
                {"name":"check","widgets":[{"index":0,"rect":[1,2,11,12],"rotation":90}]}
            ]}"#
                .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(!result.accepted);
    assert!(editing.pending_form_mutations.is_empty());
    let fields = editing.collected_form_fields();
    let rich = fields.iter().find(|field| field.name == "rich").unwrap();
    let rect = rich.widgets[0].rect.unwrap();
    assert_eq!(rect.left as f64 / 1_000_000.0, 50.0);
    assert_eq!(rect.right as f64 / 1_000_000.0, 250.0);
    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let check_dict = saved_field_dict(&reloaded.document, "check");
    let check_rect = check_dict.get(b"Rect").unwrap().as_array().unwrap();
    assert_eq!(check_rect[0].as_float().unwrap(), 50.0);
    assert_eq!(check_rect[2].as_float().unwrap(), 80.0);
    let check_ap = check_dict.get(b"AP").unwrap().as_dict().unwrap();
    let check_normal = resolved_object(&reloaded.document, check_ap.get(b"N").unwrap())
        .as_dict()
        .unwrap();
    let off = resolved_object(&reloaded.document, check_normal.get(b"Off").unwrap())
        .as_stream()
        .unwrap();
    let bbox = off.dict.get(b"BBox").unwrap().as_array().unwrap();
    assert_eq!(bbox[2].as_float().unwrap(), 30.0);
    assert_eq!(bbox[3].as_float().unwrap(), 30.0);
    let content = String::from_utf8_lossy(&off.get_plain_content().unwrap()).into_owned();
    assert_eq!(content, "1 g 0 0 30 30 re f");
}

#[cfg(feature = "edit")]
#[test]
fn readonly_field_ignores_geometry_and_rotation_mutations() {
    let bytes = readonly_validate_form_pdf("event.value = event.value;");
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[],"alerts":[],"mutations":[
                {"name":"locked","widgets":[{"index":0,"rect":[10,20,30,40],"rotation":90}]}
            ]}"#
            .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("locked", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    let fields = editing.collected_form_fields();
    let locked = fields.iter().find(|field| field.name == "locked").unwrap();
    let rect = locked.widgets[0].rect.unwrap();
    assert_eq!(rect.left as f64 / 1_000_000.0, 0.0);
    assert_eq!(rect.right as f64 / 1_000_000.0, 100.0);
    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let dict = saved_field_dict(&reloaded.document, "locked");
    let rect = dict.get(b"Rect").unwrap().as_array().unwrap();
    assert_eq!(rect[2].as_float().unwrap(), 100.0);
    assert!(dict.get(b"MK").is_err());
}

#[cfg(feature = "edit")]
#[test]
fn icon_artwork_mutation_queues_and_saves_embedded_streams() {
    let bytes = js_actions_pdf();
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
        assert_eq!(request.action, js::ActionKind::Validate);
        Ok(js::JsValue::String(
            r#"TJS1:{"rc":true,"value":null,"updates":[],"alerts":[],"mutations":[
                {"name":"check",
                 "icon_artworks":[{"face":0,"bytes":[255,0,0],"format":"raw-rgb","width":1,"height":1}],
                 "widgets":[{"index":0,"icon_artwork":{"face":1,"bytes":[0,255,0,128],"format":"raw-rgba","width":1,"height":1}}]}
            ]}"#
                .to_string(),
        ))
    });
    let result = editing
        .run_field_action_with_provider("rich", "validate", &mut provider)
        .unwrap();
    assert!(result.accepted);
    let mutation = editing.pending_form_mutations.get("check").unwrap();
    assert_eq!(mutation.icon_artworks.len(), 1);
    assert_eq!(mutation.icon_artworks[0].face, 0);
    assert_eq!(mutation.widgets[0].icon_artwork.as_ref().unwrap().face, 1);

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let dict = saved_field_dict(&reloaded.document, "check");
    let mk = dict.get(b"MK").unwrap().as_dict().unwrap();
    let normal_icon = mk.get(b"I").unwrap().as_reference().unwrap();
    let rollover_icon = mk.get(b"RI").unwrap().as_reference().unwrap();
    let normal = reloaded
        .document
        .get_object(normal_icon)
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(
        normal.dict.get(b"Subtype").unwrap().as_name().unwrap(),
        b"Form"
    );
    let resources = normal.dict.get(b"Resources").unwrap().as_dict().unwrap();
    let image_id = resources
        .get(b"XObject")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Im0")
        .unwrap()
        .as_reference()
        .unwrap();
    let image = reloaded
        .document
        .get_object(image_id)
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(image.dict.get(b"Width").unwrap().as_i64().unwrap(), 1);
    assert_eq!(
        image.dict.get(b"ColorSpace").unwrap().as_name().unwrap(),
        b"DeviceRGB"
    );
    assert!(reloaded
        .document
        .get_object(rollover_icon)
        .unwrap()
        .as_stream()
        .is_ok());
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_button_import_icon_records_an_unsupported_web_effect() {
    let bytes = single_validate_form_pdf(
        "this.buttonImportIcon('/icons/logo.png', 1); event.value = event.value;",
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    let effect = result
        .effects
        .iter()
        .find(|effect| effect.kind == "buttonImportIcon")
        .expect("buttonImportIcon effect");
    assert_eq!(effect.target.as_deref(), Some("/icons/logo.png"));
    assert_eq!(effect.detail.as_deref(), Some("unsupported"));
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_button_import_icon_uses_registered_host_file_and_saves() {
    const PNG_4X4_RGB: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x02, 0x00, 0x00, 0x00, 0x26,
        0x93, 0x09, 0x29, 0x00, 0x00, 0x00, 0x14, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x47, 0x0C, 0x28, 0x1C, 0x34, 0x2E, 0x82, 0x03, 0x00, 0x9E, 0xA3, 0x0F,
        0xF1, 0x0C, 0x98, 0xEA, 0xE5, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
        0x60, 0x82,
    ];
    let bytes = single_validate_form_pdf(
        r#"this.buttonImportIcon("/icons/logo.png", 0);
this.buttonImportIcon("/icons/missing.png", 1);
event.value = [this.buttonGetIcon(0), this.buttonGetIcon(1)].join(",");"#,
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    assert!(editing
        .register_js_file_impl("/icons/logo.png", PNG_4X4_RGB, Some("png".to_string()))
        .is_ok());
    assert!(editing
        .register_js_file_impl("", PNG_4X4_RGB, None)
        .is_err());
    assert!(editing
        .register_js_file_impl("/empty.png", &[], None)
        .is_err());
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("/icons/logo.png,"));
    assert_eq!(
        result
            .effects
            .iter()
            .map(|effect| (
                effect.kind.as_str(),
                effect.target.as_deref(),
                effect.detail.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![(
            "buttonImportIcon",
            Some("/icons/missing.png"),
            Some("unsupported")
        )]
    );
    let mutation = editing
        .pending_form_mutations
        .get("slow")
        .expect("icon mutation queued");
    assert_eq!(mutation.icon_artworks.len(), 1);
    assert_eq!(mutation.icon_artworks[0].face, 0);
    assert_eq!(mutation.icon_artworks[0].format, "png");
    assert_eq!(mutation.icon_artworks[0].bytes, PNG_4X4_RGB);

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let dict = saved_field_dict(&reloaded.document, "slow");
    let icon_id = dict
        .get(b"MK")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"I")
        .unwrap()
        .as_reference()
        .unwrap();
    let icon = reloaded
        .document
        .get_object(icon_id)
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(
        icon.dict.get(b"Subtype").unwrap().as_name().unwrap(),
        b"Form"
    );
    let resources = icon.dict.get(b"Resources").unwrap().as_dict().unwrap();
    let image_id = resources
        .get(b"XObject")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Im0")
        .unwrap()
        .as_reference()
        .unwrap();
    let image = reloaded
        .document
        .get_object(image_id)
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(image.dict.get(b"Width").unwrap().as_i64().unwrap(), 4);
    assert_eq!(image.dict.get(b"Height").unwrap().as_i64().unwrap(), 4);

    editing.clear_js_files();
    let cleared = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(cleared.mutations.is_empty());
    assert!(cleared.effects.iter().any(|effect| {
        effect.kind == "buttonImportIcon"
            && effect.target.as_deref() == Some("/icons/logo.png")
            && effect.detail.as_deref() == Some("unsupported")
    }));
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_add_watermark_from_text_queues_and_saves_page_content() {
    let bytes = single_validate_form_pdf(
        r#"event.value = String(doc.addWatermarkFromText({
  cText: "CONFIDENTIAL",
  nFontSize: 48,
  nOpacity: 0.25,
  nRotation: 45,
  aColor: [1, 0, 0],
  bOnTop: true,
  bOnScreen: false,
  bOnPrint: true
}));"#,
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("true"));
    assert_eq!(editing.pending_watermarks.len(), 1);
    assert_eq!(editing.pending_watermarks[0].text, "CONFIDENTIAL");
    assert!(result
        .effects
        .iter()
        .all(|effect| effect.kind != "addWatermarkFromText"));

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let page_id = *reloaded.document.get_pages().get(&1).unwrap();
    let page = reloaded.document.get_dictionary(page_id).unwrap();
    let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
    let fonts = resources.get(b"Font").unwrap().as_dict().unwrap();
    assert!(fonts.has(b"TorcularWatermark"));
    assert!(resources
        .get(b"ExtGState")
        .unwrap()
        .as_dict()
        .unwrap()
        .has(b"TorcularWatermarkAlpha"));
    let content = reloaded.document.get_page_content(page_id);
    let text = String::from_utf8_lossy(&content);
    assert!(text.contains("/TorcularWatermarkAlpha gs"));
    assert!(text.contains("/TorcularWatermark 48.000000 Tf"));
    assert!(text.contains("/OC /TorcularWatermarkOCG"));
    assert!(text.contains(" BDC\n"));
    assert!(text.contains("Q\nEMC\n"));
    assert!(text.contains("(CONFIDENTIAL) Tj"));
    assert!(text.contains("1.000000 0.000000 0.000000 rg"));
    assert!(!editing.pending_watermarks[0].on_screen);
    assert!(editing.pending_watermarks[0].on_print);
    let properties = reloaded
        .document
        .catalog()
        .unwrap()
        .get(b"OCProperties")
        .unwrap()
        .as_dict()
        .unwrap();
    let ocgs = properties.get(b"OCGs").unwrap().as_array().unwrap();
    assert_eq!(ocgs.len(), 1);
    let ocg = reloaded
        .document
        .get_dictionary(ocgs[0].as_reference().unwrap())
        .unwrap();
    let usage = ocg.get(b"Usage").unwrap().as_dict().unwrap();
    assert_eq!(
        usage
            .get(b"View")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"ViewState")
            .unwrap()
            .as_name()
            .unwrap(),
        b"OFF"
    );
    assert!(resources
        .get(b"Properties")
        .unwrap()
        .as_dict()
        .unwrap()
        .iter()
        .any(|(name, _)| { name.starts_with(b"TorcularWatermarkOCG") }));
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_add_watermark_from_file_queues_and_saves_image_xobject() {
    const PNG_4X4_RGB: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x02, 0x00, 0x00, 0x00, 0x26,
        0x93, 0x09, 0x29, 0x00, 0x00, 0x00, 0x14, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x47, 0x0C, 0x28, 0x1C, 0x34, 0x2E, 0x82, 0x03, 0x00, 0x9E, 0xA3, 0x0F,
        0xF1, 0x0C, 0x98, 0xEA, 0xE5, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
        0x60, 0x82,
    ];
    let bytes = single_validate_form_pdf(
        r#"event.value = String(doc.addWatermarkFromFile({
  cDIPath: "/icons/logo.png", nScale: 100, nOpacity: 0.5, nRotation: 0,
  bOnScreen: true, bOnPrint: false
}));"#,
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    editing
        .register_js_file_impl("/icons/logo.png", PNG_4X4_RGB, Some("png".to_string()))
        .unwrap();
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("true"));
    assert_eq!(editing.pending_image_watermarks.len(), 1);
    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let page_id = *reloaded.document.get_pages().get(&1).unwrap();
    let page = reloaded.document.get_dictionary(page_id).unwrap();
    let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
    let xobjects = resources.get(b"XObject").unwrap().as_dict().unwrap();
    assert!(xobjects
        .iter()
        .any(|(name, _)| name.starts_with(b"TorcularWatermarkImage")));
    let content =
        String::from_utf8_lossy(&reloaded.document.get_page_content(page_id)).into_owned();
    assert!(content.contains("/TorcularWatermarkImage"));
    assert!(content.contains(" Do"));
    assert!(content.contains("/OC /TorcularWatermarkOCG"));
    assert!(content.contains("Q\nEMC\n"));
    assert!(resources
        .get(b"Properties")
        .unwrap()
        .as_dict()
        .unwrap()
        .iter()
        .any(|(name, _)| name.starts_with(b"TorcularWatermarkOCG")));
    assert!(editing.pending_image_watermarks[0].on_screen);
    assert!(!editing.pending_image_watermarks[0].on_print);
}

#[cfg(feature = "js-qjs")]
fn render_saved_page_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut document = TorcularDocument::open(bytes).unwrap();
    let info = document.page_info(1).unwrap().clone();
    let display_list = document.page_display_list(&info).unwrap();
    let viewport = Viewport::from_page_box(&info.page_box, 72.0);
    let pixmap = render(&display_list, &viewport).unwrap();
    (
        pixmap.width(),
        pixmap.height(),
        straight_alpha(pixmap.data()),
    )
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_fixed_print_text_watermark_saves_annotation_and_renders() {
    let bytes = single_validate_form_pdf(
        r#"event.value = String(doc.addWatermarkFromText({
  cText: "FIXED",
  nFontSize: 36,
  aColor: [1, 0, 0],
  bFixedPrint: true,
  bOnTop: false,
  bOnScreen: true,
  bOnPrint: true
}));"#,
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("true"));
    assert_eq!(editing.pending_watermarks.len(), 1);
    assert!(editing.pending_watermarks[0].fixed_print);
    assert!(!editing.pending_watermarks[0].on_top);

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let page_id = *reloaded.document.get_pages().get(&1).unwrap();
    let page = reloaded.document.get_dictionary(page_id).unwrap();
    let annots = page.get(b"Annots").unwrap().as_array().unwrap();
    let watermark = annots
        .iter()
        .filter_map(|item| {
            reloaded
                .document
                .get_dictionary(item.as_reference().ok()?)
                .ok()
        })
        .find(|dict| {
            dict.get(b"Subtype")
                .ok()
                .and_then(|value| value.as_name().ok())
                == Some(b"Watermark".as_slice())
        })
        .expect("watermark annotation");
    assert_eq!(watermark.get(b"Type").unwrap().as_name().unwrap(), b"Annot");
    let rect = watermark.get(b"Rect").unwrap().as_array().unwrap();
    let rect: Vec<f32> = rect.iter().map(|value| value.as_float().unwrap()).collect();
    assert_eq!(rect, vec![0.0, 0.0, 200.0, 200.0]);
    assert_eq!(watermark.get(b"F").unwrap().as_i64().unwrap(), 4);
    let ocg_id = watermark.get(b"OC").unwrap().as_reference().unwrap();
    let ocg = reloaded.document.get_dictionary(ocg_id).unwrap();
    assert_eq!(ocg.get(b"Type").unwrap().as_name().unwrap(), b"OCG");
    let fixed = watermark.get(b"FixedPrint").unwrap().as_dict().unwrap();
    assert_eq!(
        fixed.get(b"Type").unwrap().as_name().unwrap(),
        b"FixedPrint"
    );
    let appearance_id = watermark
        .get(b"AP")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"N")
        .unwrap()
        .as_reference()
        .unwrap();
    let form = reloaded
        .document
        .get_object(appearance_id)
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(
        form.dict.get(b"Subtype").unwrap().as_name().unwrap(),
        b"Form"
    );
    let content = String::from_utf8(form.get_plain_content().unwrap()).unwrap();
    assert!(content.contains("/TorcularWatermark 36.000000 Tf"));
    assert!(content.contains("(FIXED) Tj"));
    let page_content =
        String::from_utf8_lossy(&reloaded.document.get_page_content(page_id)).into_owned();
    assert!(!page_content.contains("FIXED"));

    let (width, height, rgba) = render_saved_page_rgba(&saved);
    assert_eq!((width, height), (200, 200));
    let red_pixels = rgba
        .chunks_exact(4)
        .filter(|pixel| pixel[0] > 150 && pixel[1] < 100 && pixel[2] < 100)
        .count();
    assert!(
        red_pixels > 0,
        "the saved watermark annotation should paint"
    );
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_fixed_print_image_watermark_saves_annotation_and_renders() {
    const PNG_4X4_RGB: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x02, 0x00, 0x00, 0x00, 0x26,
        0x93, 0x09, 0x29, 0x00, 0x00, 0x00, 0x14, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x47, 0x0C, 0x28, 0x1C, 0x34, 0x2E, 0x82, 0x03, 0x00, 0x9E, 0xA3, 0x0F,
        0xF1, 0x0C, 0x98, 0xEA, 0xE5, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
        0x60, 0x82,
    ];
    let bytes = single_validate_form_pdf(
        r#"event.value = String(doc.addWatermarkFromFile({
  cDIPath: "/icons/logo.png",
  nScale: 100,
  nOpacity: 0.5,
  bFixedPrint: true,
  bOnTop: false,
  bOnScreen: false,
  bOnPrint: true
}));"#,
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    editing
        .register_js_file_impl("/icons/logo.png", PNG_4X4_RGB, Some("png".to_string()))
        .unwrap();
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("true"));
    assert_eq!(editing.pending_image_watermarks.len(), 1);
    assert!(editing.pending_image_watermarks[0].fixed_print);

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let page_id = *reloaded.document.get_pages().get(&1).unwrap();
    let page = reloaded.document.get_dictionary(page_id).unwrap();
    let watermark = page
        .get(b"Annots")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| {
            reloaded
                .document
                .get_dictionary(item.as_reference().ok()?)
                .ok()
        })
        .find(|dict| {
            dict.get(b"Subtype")
                .ok()
                .and_then(|value| value.as_name().ok())
                == Some(b"Watermark".as_slice())
        })
        .expect("watermark annotation");
    assert_eq!(watermark.get(b"F").unwrap().as_i64().unwrap(), 36);
    assert!(watermark.get(b"FixedPrint").unwrap().as_dict().is_ok());
    let appearance_id = watermark
        .get(b"AP")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"N")
        .unwrap()
        .as_reference()
        .unwrap();
    let form = reloaded
        .document
        .get_object(appearance_id)
        .unwrap()
        .as_stream()
        .unwrap();
    let resources = form.dict.get(b"Resources").unwrap().as_dict().unwrap();
    assert!(resources
        .get(b"XObject")
        .unwrap()
        .as_dict()
        .unwrap()
        .iter()
        .any(|(name, _)| name.starts_with(b"TorcularWatermarkImage")));
    let page_content =
        String::from_utf8_lossy(&reloaded.document.get_page_content(page_id)).into_owned();
    assert!(!page_content.contains("TorcularWatermarkImage"));

    let (_, _, original) = render_saved_page_rgba(&bytes);
    let (_, _, saved_pixels) = render_saved_page_rgba(&saved);
    assert_eq!(original.len(), saved_pixels.len());
    let changed = original
        .chunks_exact(4)
        .zip(saved_pixels.chunks_exact(4))
        .filter(|(left, right)| left != right)
        .count();
    assert!(
        changed > 0,
        "the saved image watermark annotation should paint"
    );
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_named_icons_import_save_reopen_and_alias() {
    const PNG_4X4_RGB: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x02, 0x00, 0x00, 0x00, 0x26,
        0x93, 0x09, 0x29, 0x00, 0x00, 0x00, 0x14, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x47, 0x0C, 0x28, 0x1C, 0x34, 0x2E, 0x82, 0x03, 0x00, 0x9E, 0xA3, 0x0F,
        0xF1, 0x0C, 0x98, 0xEA, 0xE5, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
        0x60, 0x82,
    ];
    let bytes = single_validate_form_pdf(
        r#"
if (doc.icons === null) {
  event.value = "import:" + doc.importIcon("logo", "/icons/logo.png");
} else {
  var list = doc.icons || [];
  var names = [];
  for (var index = 0; index < list.length; index++) {
    names.push(list[index].name + ":" + list[index].format + ":" +
      list[index].width + "x" + list[index].height);
  }
  var icon = doc.getIcon("logo");
  var alias = doc.addIcon("alias", icon);
  var removed = doc.removeIcon("alias");
  event.value = ["read", names.join(","), icon ? icon.name : "none",
    alias, removed, doc.icons.length].join(":");
}
"#,
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    editing
        .register_js_file_impl("/icons/logo.png", PNG_4X4_RGB, None)
        .unwrap();
    let first = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(first.accepted);
    assert_eq!(first.value_string().as_deref(), Some("import:0"));
    assert_eq!(editing.pending_icon_edits.len(), 1);
    assert_eq!(editing.pending_icon_edits[0].name, "logo");
    assert!(!editing.pending_icon_edits[0].remove);

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reopened = TorcularDocument::open(&saved).unwrap();
    let icons = torcular_content::document_icons(&reopened.document);
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].name, "logo");
    assert_eq!(icons[0].format, "png");
    assert_eq!(icons[0].width, Some(4));
    assert_eq!(icons[0].height, Some(4));
    let catalog = reopened.document.catalog().unwrap();
    let names = catalog
        .get_deref(b"Names", &reopened.document)
        .unwrap()
        .as_dict()
        .unwrap();
    assert!(
        names
            .get(b"TorcularIcons")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"Names")
            .unwrap()
            .as_array()
            .unwrap()
            .len()
            == 2
    );

    let mut second = TorcularDocument::open_for_editing(&saved).unwrap();
    let result = second
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(
        result.value_string().as_deref(),
        Some("read:logo:png:4x4:logo:true:true:1")
    );
    assert_eq!(second.pending_icon_edits.len(), 2);
    assert_eq!(second.pending_icon_edits[0].name, "alias");
    assert_eq!(
        second.pending_icon_edits[0].source_icon.as_deref(),
        Some("logo")
    );
    assert_eq!(second.pending_icon_edits[1].name, "alias");
    assert!(second.pending_icon_edits[1].remove);
    let saved_again = second.save_with_values_impl(&[], false, true).unwrap();
    let reopened_again = TorcularDocument::open(&saved_again).unwrap();
    let icons = torcular_content::document_icons(&reopened_again.document);
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].name, "logo");
}

#[cfg(all(feature = "js-qjs", feature = "edit"))]
#[test]
fn quickjs_event_rich_value_and_widget_geometry_pending_state_persist() {
    let bytes = single_validate_form_pdf(
        "var w = this.getWidget(0); w.rect = [5, 10, 105, 40]; w.rotation = 90; event.richValue = [\"<b>event</b>\"];",
    );
    let mut editing = TorcularDocument::open_for_editing(&bytes).unwrap();
    let result = editing
        .run_field_action_impl("slow", "validate", None)
        .unwrap();
    assert!(result.accepted);
    assert_eq!(result.value_string().as_deref(), Some("event"));
    let fields = editing.collected_form_fields();
    let slow = fields.iter().find(|field| field.name == "slow").unwrap();
    assert_eq!(slow.value.as_deref(), Some("event"));
    assert_eq!(slow.rich_text.as_deref(), Some("<b>event</b>"));
    let rect = slow.widgets[0].rect.unwrap();
    assert_eq!(
        (
            rect.left as f64 / 1_000_000.0,
            rect.bottom as f64 / 1_000_000.0,
            rect.right as f64 / 1_000_000.0,
            rect.top as f64 / 1_000_000.0,
        ),
        (5.0, 10.0, 105.0, 40.0)
    );

    let saved = editing.save_with_values_impl(&[], false, true).unwrap();
    assert!(saved.starts_with(&bytes));
    let reloaded = TorcularDocument::open(&saved).unwrap();
    let dict = saved_field_dict(&reloaded.document, "slow");
    assert_eq!(
        dict.get(b"RV").unwrap().as_str().unwrap(),
        b"<b>event</b>".as_slice()
    );
    assert_eq!(
        dict.get(b"V").unwrap().as_str().unwrap(),
        b"event".as_slice()
    );
    let rect = dict.get(b"Rect").unwrap().as_array().unwrap();
    assert_eq!(rect[0].as_float().unwrap(), 5.0);
    assert_eq!(rect[2].as_float().unwrap(), 105.0);
    let mk = dict.get(b"MK").unwrap().as_dict().unwrap();
    assert_eq!(mk.get(b"R").unwrap().as_i64().unwrap(), 90);
}

fn windfoil_fixture_pdf(content: &[u8]) -> Vec<u8> {
    let mut document = LopdfDocument::new();
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, content.to_vec()));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn windfoil_scene_exports_supported_rect_and_warns_on_clip() {
    let mut rect_doc = TorcularDocument::open(&windfoil_fixture_pdf(b"10 20 60 40 re f")).unwrap();
    let (width, height, scene) = rect_doc.windfoil_scene_impl(1, 72.0).unwrap();
    assert_eq!((width, height), (200, 100));
    assert!(scene.warnings.is_empty(), "{:?}", scene.warnings);
    assert_eq!(scene.instance_count(), 1);
    assert_eq!(scene.instances.len(), 16);
    assert!(!scene.curves.is_empty());
    assert!(!scene.rows.is_empty());

    let mut clip_doc = TorcularDocument::open(&windfoil_fixture_pdf(
        b"q 10 10 50 50 re W n 0 0 100 100 re f Q",
    ))
    .unwrap();
    let (_, _, clipped) = clip_doc.windfoil_scene_impl(1, 72.0).unwrap();
    assert!(
        clipped
            .warnings
            .iter()
            .any(|warning| warning.contains("clips unsupported")),
        "expected clip fallback warning, got {:?}",
        clipped.warnings
    );
    assert!(!clipped.is_supported());
}

#[test]
fn page_diagnostics_returns_display_list_diagnostics_array() {
    let bytes = sample_pdf();
    let mut document = TorcularDocument::open(&bytes).unwrap();
    document.render_tile_impl(1, 72.0, 0, 0, 64).unwrap();
    let diagnostics = document.page_diagnostics_impl(1).unwrap();
    assert!(diagnostics.iter().all(|note| !note.is_empty()));
    assert!(document.page_diagnostics_impl(99).is_err());
}
