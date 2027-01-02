//! Images: those of a conversation on their way here, and those of the user on their way there.

use std::{fs, path::PathBuf, sync::Arc};

use sepulkit_core::blob::BlobId;
use sepulkit_desktop::{key::SessionKey, link::Link, store};
use sepulkit_editor::{Draft, File, Image, Part, Prompt};
use sepulkit_transcript::{
    gallery::{self, Source},
    parts::Picture as Drawn,
    pixels::DAMAGED,
};

use super::{Core, blocking};
use crate::{
    message::{Attached, Picture, Show},
    pictures,
};

/// After so many new ones, it's time to look whether they need too much space.
const OFTEN: usize = 20;

/// Where an image is.
enum Origin {
    Talk(Source, Link),
    Extension(Arc<Drawn>),
}

/// What Kotlin says about a picture that the user adds.
pub(super) struct Added {
    pub file: PathBuf,
    pub name: Option<String>,
    pub media_type: String,
    pub width: u32,
    pub height: u32,
}

impl Core {
    /// Kotlin is about to show this image, with so many pixels at most on its longer side.
    pub(super) fn load_image(&mut self, session: &SessionKey, name: String, most: Option<u32>) {
        let chat = self.talk(session).map(|talk| talk.chat.clone());
        let source = match self.picture(session, &name) {
            Some(picture) => Some(Origin::Extension(picture)),
            None => {
                let talk = self.talk(session);
                let source = talk.and_then(|talk| talk.image(&name).cloned());
                let link = self.host(&session.host).map(|host| host.link.clone());
                source
                    .zip(link)
                    .map(|(source, link)| Origin::Talk(source, link))
            }
        };
        let Some(source) = source else {
            let problem = "It isn't there any more.".to_owned();
            return self.tell(Show::Image {
                image: name,
                most,
                picture: Picture::Failed { problem },
            });
        };
        let wish = (name.clone(), most);
        // It's on its way already.
        if !self.loading.insert(wish.clone()) {
            return;
        }
        let chat = chat.unwrap_or_else(|| session.chat());
        let folder = self.start.pictures.clone();
        let file = folder.join(pictures::file_name(&name, most));
        let own = match &source {
            Origin::Talk(source, _) => pictures::own(source).map(str::to_owned),
            Origin::Extension(_) => None,
        };
        let larger = pictures::names_of_larger(&name, most);
        let known: Vec<_> = own.into_iter().chain(larger).collect();
        let files = self.files.clone();
        let work = async move {
            let mut known = known.into_iter().map(move |name| folder.join(name));
            let find = move || known.find(|file| pictures::use_again(file));
            if let Some(file) = blocking(find).await.flatten() {
                return Ok((file, false));
            }
            let content = match source {
                Origin::Talk(Source::Far(read), link) => {
                    let side = most.unwrap_or_default();
                    let order = gallery::Order {
                        read,
                        most: (side, side),
                    };
                    let answer = link.read_image(order, chat, most.is_some()).await;
                    gallery::content(&answer.map_err(|problem| problem.to_string())?)
                }
                Origin::Talk(Source::Here(data), _) => data.content(),
                Origin::Extension(picture) => Some(picture.content.clone()),
            };
            let content = content.ok_or(DAMAGED)?;
            let new = file.clone();
            let written = files.give(move || pictures::write(&new, &content)).await;
            written.unwrap_or_else(|| Err("This picture can't be shown.".into()))?;
            Ok((file, true))
        };
        self.spawn(work, move |core, done: Result<_, String>| {
            core.loading.remove(&wish);
            let picture = match done {
                Ok((file, is_new)) => {
                    core.loaded += usize::from(is_new);
                    if core.loaded >= OFTEN {
                        core.loaded = 0;
                        core.make_room();
                    }
                    Picture::There { file }
                }
                Err(problem) => Picture::Failed { problem },
            };
            core.tell(Show::Image {
                image: name,
                most,
                picture,
            });
        });
    }

    pub(super) fn make_room(&self) {
        self.keep_pictures(pictures::MOST);
    }

    /// Nobody knows which of them belong to whom, but those that somebody needs again come back.
    pub(super) fn forget_pictures(&self) {
        self.keep_pictures(0);
    }

    fn keep_pictures(&self, most: u64) {
        let folder = self.start.pictures.clone();
        let work = self.files.give(move || pictures::make_room(&folder, most));
        self.spawn(work, |_, done| {
            if let Some(Err(error)) = done {
                tracing::debug!("can't make room for new pictures: {error}");
            }
        });
    }

    /// The user adds a picture to what they're writing.
    pub(super) fn attach(&mut self, session: SessionKey, added: Added) {
        let folder = self.store.folder().to_owned();
        let known = self.start.pictures.clone();
        let file = added.file.clone();
        let work = blocking(move || {
            let content = fs::read(&added.file)?;
            let _ = fs::remove_file(&added.file);
            let hash = pictures::hash(&content);
            // It's shown in the conversation soon, and then nobody has to load it from the host.
            let _ = pictures::write(&known.join(&hash), &content);
            let image = Image {
                blob: BlobId(hash),
                media_type: added.media_type,
                width: added.width,
                height: added.height,
                name: added.name,
                content: Some(content.into()),
            };
            // Kotlin shows it from there, so it has to be there now and not only soon.
            let parts = vec![Part::Image(image.clone())];
            store::save_images(&folder, &Draft::from(Prompt { parts }))?;
            Ok::<_, std::io::Error>(image)
        });
        self.spawn(work, move |core, done| {
            match done {
                Some(Ok(image)) => {
                    let images = &mut core.desk(&session).images;
                    // Twice the same picture doesn't say more.
                    images.retain(|it| it.blob != image.blob);
                    images.push(image);
                    core.draft_changed(&session);
                }
                problem => {
                    let why = problem.and_then(Result::err);
                    let why = why.map(|error| format!(" {error}."));
                    let text = format!("This picture can't be sent.{}", why.unwrap_or_default());
                    core.tell(Show::Problem { text });
                }
            }
            core.tell_attached(&session, Some(file));
        });
    }

    pub(super) fn detach(&mut self, session: &SessionKey, id: &str) {
        let desk = self.desk(session);
        desk.images.retain(|it| it.blob.0 != id);
        let gone = desk.files.extract_if(.., |it| it.path == id);
        let gone: Vec<File> = gone.collect();
        self.draft_changed(session);
        self.forget_files(&gone);
        self.tell_attached(session, None);
    }

    pub(super) fn tell_attached(&self, session: &SessionKey, done: Option<PathBuf>) {
        let desk = self.desks.iter().find(|desk| desk.session == *session);
        let images = desk.into_iter().flat_map(|desk| &desk.images);
        let images = images.filter_map(|image| {
            Some(Attached {
                id: image.blob.0.clone(),
                name: image.name.clone(),
                picture: Some(store::image_path(self.store.folder(), &image.blob)?),
            })
        });
        let files = desk.into_iter().flat_map(|desk| &desk.files);
        let files = files.map(|file| Attached {
            id: file.path.clone(),
            name: Some(file.label.clone()),
            picture: None,
        });
        self.tell(Show::Attached {
            session: session.clone(),
            all: images.chain(files).collect(),
            done,
        });
    }
}
