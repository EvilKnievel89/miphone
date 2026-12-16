//! The pictures of contacts. Each is loaded from the server when it is to be shown for the
//! first time, and kept for the next start.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui;
use egui::emath::GuiRounding as _;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, RgbaImage};
use miphone::micollab::{Client, Contact};
use miphone::store::StoredPicture;
use tokio::sync::mpsc;

/// Edge length in pixels pictures are kept in. They are never shown larger than that.
const EDGE: u32 = 192;
/// So many are loaded at the same time.
const AT_ONCE: usize = 4;
/// A picture that could not be loaded is asked for again after this time.
const RETRY: Duration = Duration::from_secs(60);
/// New pictures are stored together, once none came for this time.
const SETTLED: Duration = Duration::from_secs(3);

/// A picture ready to be shown, in any window and size.
#[derive(Clone)]
pub struct Photo(Arc<Shown>);

struct Shown {
    image: RgbaImage,
    /// The picture as the graphics card has it, by its edge length in pixels.
    textures: Mutex<HashMap<u32, egui::TextureHandle>>,
}

impl PartialEq for Photo {
    fn eq(&self, other: &Photo) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Photo {}

impl std::fmt::Debug for Photo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Photo({} px)", self.0.image.width())
    }
}

impl Photo {
    pub fn new(image: RgbaImage) -> Photo {
        Photo(Arc::new(Shown { image, textures: Mutex::default() }))
    }

    /// Draws the picture into a square. It is scaled to the very pixels it covers: left to
    /// the graphics card, a picture made much smaller looks ragged.
    pub fn paint(&self, ui: &egui::Ui, square: egui::Rect, radius: impl Into<egui::CornerRadius>) {
        let scale = ui.ctx().pixels_per_point();
        let edge = (square.width() * scale).round().max(1.0) as u32;
        let texture = self.0.textures.lock().unwrap().entry(edge).or_insert_with(|| self.texture(ui.ctx(), edge)).id();
        let place = egui::Rect::from_min_size(square.min.round_to_pixels(scale), egui::Vec2::splat(edge as f32 / scale));
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().add(egui::epaint::RectShape::filled(place, radius, egui::Color32::WHITE).with_texture(texture, whole));
    }

    fn texture(&self, ctx: &egui::Context, edge: u32) -> egui::TextureHandle {
        let image = image::imageops::resize(&self.0.image, edge, edge, FilterType::CatmullRom);
        let image = egui::ColorImage::from_rgba_unmultiplied([edge as usize, edge as usize], &image);
        ctx.load_texture("contact_picture", image, egui::TextureOptions::LINEAR)
    }
}

/// What the background is asked for: the contact and the link its picture has now.
type Request = (String, String);

/// What came of it. No picture although there is a link to one is `Ok(None)`.
#[derive(Debug)]
pub struct Loaded {
    contact: String,
    link: String,
    picture: Result<Option<Vec<u8>>>,
}

enum State {
    Loading,
    Missing,
    Failed(Instant),
    /// The picture file, until the picture is shown for the first time.
    Stored(Vec<u8>),
    Ready(Vec<u8>, Photo),
}

#[derive(Default)]
pub struct Pictures {
    /// By the id of the contact, with the link it was loaded for.
    known: HashMap<String, (String, State)>,
    requests: Option<mpsc::UnboundedSender<Request>>,
    /// When the last one came that is not stored yet.
    unsaved: Option<Instant>,
}

impl Pictures {
    /// Starts with the pictures stored before. The receiver is for [`load`].
    pub fn start(stored: Vec<StoredPicture>) -> (Pictures, mpsc::UnboundedReceiver<Request>) {
        let known = stored.into_iter().map(|picture| (picture.contact, (picture.link, State::Stored(picture.data)))).collect();
        let (requests, receiver) = mpsc::unbounded_channel();
        (Pictures { known, requests: Some(requests), unsaved: None }, receiver)
    }

    /// The picture of a contact. One that is not there yet is asked for, and is there later.
    pub fn of(&mut self, contact: &Contact) -> Option<Photo> {
        self.get(&contact.id, contact.picture.as_deref()?)
    }

    /// The same for a contact known by its id and the link to its picture.
    pub fn get(&mut self, contact: &str, link: &str) -> Option<Photo> {
        if let Some((known, state)) = self.known.get_mut(contact)
            && known == link
        {
            if let State::Stored(data) = state {
                *state = match decode(data) {
                    Ok(image) => State::Ready(std::mem::take(data), Photo::new(image)),
                    Err(_) => State::Missing,
                };
            }
            match state {
                State::Ready(_, photo) => return Some(photo.clone()),
                State::Failed(at) if at.elapsed() >= RETRY => {}
                _ => return None,
            }
        }
        let requests = self.requests.as_ref()?;
        if requests.send((contact.to_string(), link.to_string())).is_ok() {
            self.known.insert(contact.to_string(), (link.to_string(), State::Loading));
        }
        None
    }

    pub fn on_loaded(&mut self, loaded: Loaded) {
        let state = match loaded.picture {
            Ok(Some(data)) => {
                self.unsaved = Some(Instant::now());
                State::Stored(data)
            }
            Ok(None) => State::Missing,
            Err(_) => State::Failed(Instant::now()),
        };
        // The contact may have got another picture meanwhile; that one is on its way then.
        if self.known.get(&loaded.contact).is_none_or(|(link, _)| *link == loaded.link) {
            self.known.insert(loaded.contact, (loaded.link, state));
        }
    }

    /// How long until the new pictures are to be stored; `None` if there are none.
    pub fn save_in(&self) -> Option<Duration> {
        self.unsaved.map(|at| SETTLED.saturating_sub(at.elapsed()))
    }

    /// The pictures to store: those the contacts still have. `None` if none is new.
    pub fn to_save(&mut self, contacts: &[Contact]) -> Option<Vec<StoredPicture>> {
        self.unsaved.take()?;
        let stored = |contact: &Contact| {
            let (link, state) = self.known.get(&contact.id).filter(|(link, _)| contact.picture.as_ref() == Some(link))?;
            match state {
                State::Stored(data) | State::Ready(data, _) => Some(StoredPicture { contact: contact.id.clone(), link: link.clone(), data: data.clone() }),
                _ => None,
            }
        };
        Some(contacts.iter().filter_map(stored).collect())
    }

    /// Makes a picture known without a server, for the demo mode.
    pub fn insert_sample(&mut self, contact: &str, link: &str, image: RgbaImage) {
        self.known.insert(contact.into(), (link.into(), State::Ready(Vec::new(), Photo::new(image))));
    }
}

/// Loads the pictures asked for. Ends when the window drops its end of `requests` (logout).
pub async fn load(client: Arc<Client>, mut requests: mpsc::UnboundedReceiver<Request>, done: impl Fn(Loaded)) {
    let mut running = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            request = requests.recv(), if running.len() < AT_ONCE => {
                let Some((contact, link)) = request else { return };
                let client = client.clone();
                running.spawn(async move {
                    let picture = match client.picture(&contact).await {
                        // A file that is no picture is as good as none.
                        Ok(file) => Ok(file.and_then(|file| prepare(&file).ok())),
                        Err(e) => Err(e),
                    };
                    Loaded { contact, link, picture }
                });
            }
            Some(Ok(loaded)) = running.join_next() => done(loaded),
        }
    }
}

fn decode(file: &[u8]) -> Result<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(file)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(8192), Some(8192), Some(256 * 1024 * 1024));
    reader.limits(limits);
    Ok(reader.decode()?.into_rgba8())
}

/// The picture as it is kept: the square in its middle, and not larger than needed.
fn prepare(file: &[u8]) -> Result<Vec<u8>> {
    let image = decode(file)?;
    let (width, height) = image.dimensions();
    if width == height && width <= EDGE {
        return Ok(file.to_vec());
    }
    let edge = width.min(height);
    let mut square = image::imageops::crop_imm(&image, (width - edge) / 2, (height - edge) / 2, edge, edge).to_image();
    if edge > EDGE {
        square = image::imageops::resize(&square, EDGE, EDGE, FilterType::Triangle);
    }
    let mut small = Vec::new();
    square.write_to(&mut Cursor::new(&mut small), ImageFormat::Png)?;
    Ok(small)
}

/// A made-up portrait for the demo mode.
pub fn sample(background: [u8; 3], clothes: [u8; 3]) -> RgbaImage {
    RgbaImage::from_fn(EDGE, EDGE, |x, y| {
        let (x, y) = ((x as f32 + 0.5) / EDGE as f32 - 0.5, (y as f32 + 0.5) / EDGE as f32);
        let inside = |cx: f32, cy: f32, rx: f32, ry: f32| ((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2) <= 1.0;
        let [r, g, b] = if inside(0.0, 0.42, 0.16, 0.2) && !inside(0.0, 0.2, 0.2, 0.1) {
            [232, 190, 160]
        } else if inside(0.0, 0.36, 0.2, 0.22) {
            [92, 62, 44]
        } else if inside(0.0, 1.02, 0.36, 0.36) {
            clothes
        } else {
            background.map(|c| (c as f32 * (1.1 - 0.3 * y)).min(255.0) as u8)
        };
        image::Rgba([r, g, b, 255])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        // Red in the middle, blue at both ends of the longer side.
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            let edge = width.min(height);
            let inside = |at: u32, length: u32| at >= (length - edge) / 2 && at < (length + edge) / 2;
            if inside(x, width) && inside(y, height) { image::Rgb([200, 20, 20]) } else { image::Rgb([20, 20, 200]) }
        });
        let mut file = Vec::new();
        image.write_to(&mut Cursor::new(&mut file), format).unwrap();
        file
    }

    fn contact(id: &str, link: Option<&str>) -> Contact {
        Contact { id: id.into(), picture: link.map(str::to_string), ..Contact::default() }
    }

    #[test]
    fn keeps_the_square_in_the_middle() {
        // A small square stays the file it is.
        let small = file(64, 64, ImageFormat::Jpeg);
        assert_eq!(prepare(&small).unwrap(), small);
        for (width, height, edge) in [(600, 400, EDGE), (100, 150, 100), (1000, 1000, EDGE)] {
            let image = decode(&prepare(&file(width, height, ImageFormat::Png)).unwrap()).unwrap();
            assert_eq!(image.dimensions(), (edge, edge));
            for (x, y) in [(2, 2), (edge - 3, 2), (edge / 2, edge / 2), (edge - 3, edge - 3)] {
                assert!(image.get_pixel(x, y)[0] > 150, "{width}x{height} at {x},{y}");
            }
        }
        assert!(prepare(b"<html>no picture</html>").is_err() && prepare(b"").is_err());
    }

    #[test]
    fn asks_once_and_stores_what_came() {
        let (mut pictures, mut requests) = Pictures::start(Vec::new());
        let (erika, max) = (contact("c-1", Some("link?1")), contact("c-2", None));
        assert!(pictures.of(&erika).is_none() && pictures.of(&erika).is_none() && pictures.of(&max).is_none());
        assert_eq!(requests.try_recv().unwrap(), ("c-1".to_string(), "link?1".to_string()));
        assert!(requests.try_recv().is_err(), "asked once, and not for a contact without a picture");
        assert!(pictures.save_in().is_none() && pictures.to_save(&[]).is_none());

        let data = file(64, 64, ImageFormat::Jpeg);
        let loaded = |link: &str, picture| Loaded { contact: "c-1".into(), link: link.into(), picture };
        pictures.on_loaded(loaded("link?1", Ok(Some(data.clone()))));
        let photo = pictures.of(&erika).expect("a picture");
        assert_eq!(pictures.of(&erika), Some(photo));
        assert!(pictures.save_in().is_some());
        let stored = pictures.to_save(&[erika.clone(), max]).unwrap();
        assert_eq!(stored, [StoredPicture { contact: "c-1".into(), link: "link?1".into(), data }]);
        assert!(pictures.to_save(std::slice::from_ref(&erika)).is_none(), "nothing new");

        // At the next start it is there at once, until the contact gets another one.
        let (mut pictures, mut requests) = Pictures::start(stored);
        assert!(pictures.of(&erika).is_some() && requests.try_recv().is_err());
        let changed = contact("c-1", Some("link?2"));
        assert!(pictures.of(&changed).is_none());
        assert_eq!(requests.try_recv().unwrap().1, "link?2");
        pictures.on_loaded(loaded("link?1", Ok(None)));
        assert!(pictures.of(&changed).is_none() && requests.try_recv().is_err(), "an answer to the earlier request");
        // What fails or is not there is not asked for again and again.
        pictures.on_loaded(loaded("link?2", Err(anyhow::anyhow!("no connection"))));
        assert!(pictures.of(&changed).is_none() && requests.try_recv().is_err());
        pictures.on_loaded(loaded("link?2", Ok(None)));
        assert!(pictures.of(&changed).is_none() && requests.try_recv().is_err());
    }
}
