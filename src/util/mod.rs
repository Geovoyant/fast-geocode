pub(crate) mod bits;
pub(crate) mod codec;
pub(crate) mod fold;
pub mod geo;
pub(crate) mod hilbert;
pub(crate) mod iso;
pub(crate) mod memo;
pub(crate) mod random;
pub(crate) mod street_words;
pub(crate) mod text;
pub(crate) mod transliterate;
pub(crate) mod unions;

#[cfg(test)]
pub(crate) fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).expect("create the copy");
    for entry in std::fs::read_dir(from).expect("read the directory") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

pub(crate) fn unpacked(frame: &[u8]) -> Option<Vec<u8>> {
    let size = zstd::zstd_safe::get_frame_content_size(frame).ok()??;
    zstd::bulk::decompress(frame, usize::try_from(size).ok()?).ok()
}
