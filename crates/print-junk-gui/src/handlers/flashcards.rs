use pdf_async_runtime::PdfUpdate;
use std::path::PathBuf;

pub fn handle_load_text(
    text: &str,
    has_headers: bool,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let (table, warnings) = pdf_flashcards::parse_pasted_table(text, has_headers);
    let _ = update_tx.send(PdfUpdate::FlashcardsTableLoaded { table, warnings });
}

pub async fn handle_load_csv(
    input_path: PathBuf,
    has_headers: bool,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match pdf_flashcards::load_table_from_csv(&input_path, has_headers).await {
        Ok((table, warnings)) => {
            for w in &warnings {
                log::warn!("Flashcard CSV: {w}");
            }
            let _ = update_tx.send(PdfUpdate::FlashcardsTableLoaded { table, warnings });
        }
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load CSV: {e}"),
            });
        }
    }
}

pub async fn handle_load_config(path: PathBuf, update_tx: &pdf_async_runtime::UpdateSender) {
    use pdf_flashcards::LoadedFile;

    match pdf_flashcards::load_flashcard_file(&path).await {
        Ok(LoadedFile::Deck(deck)) => {
            log::info!(
                "Loaded flashcard deck ({} cards) from {}",
                deck.cards.len(),
                path.display()
            );
            let _ = update_tx.send(PdfUpdate::FlashcardsConfigLoaded {
                options: deck.options,
                cards: Some(deck.cards),
            });
        }
        Ok(LoadedFile::Layout(options)) => {
            log::info!("Loaded flashcard layout from {}", path.display());
            let _ = update_tx.send(PdfUpdate::FlashcardsConfigLoaded {
                options,
                cards: None,
            });
        }
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load layout: {e}"),
            });
        }
    }
}

pub async fn handle_generate(
    cards: Vec<pdf_flashcards::Flashcard>,
    options: pdf_flashcards::FlashcardOptions,
    output_path: PathBuf,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match pdf_flashcards::generate_pdf(&cards, &options, &output_path).await {
        Ok(()) => {
            let _ = update_tx.send(PdfUpdate::FlashcardsComplete {
                path: output_path,
                card_count: cards.len(),
            });
        }
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to generate PDF: {e}"),
            });
        }
    }
}
