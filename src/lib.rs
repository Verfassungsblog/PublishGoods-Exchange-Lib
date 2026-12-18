use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt::Display;
use std::fs::{create_dir, create_dir_all};
use std::path::PathBuf;
use std::time::Duration;
use async_recursion::async_recursion;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time;
use tokio_rustls::TlsStream;
use crate::export_formats::ExportFormat;
use crate::projects::PreparedProject;

pub mod certs;
pub mod projects;
pub mod deprecated;
pub mod export_formats;

#[derive(bincode::Decode, bincode::Encode)]
pub enum Message{
    RenderingRequest(RenderingRequest),
    TemplateDataRequest(TemplateDataRequest),
    TemplateDataResult(TemplateDataResult),
    RenderingRequestStatus(RenderingStatus),
    CommunicationError(CommunicationError),
    UnexpectedError(String),
    /// Must stay the last variant: bincode encodes variants by position
    RenderingRequestV2(RenderingRequestV2),
}

#[derive(bincode::Decode, bincode::Encode)]
pub struct TemplateDataResult{
    #[bincode(with_serde)]
    pub template_id: uuid::Uuid,
    #[bincode(with_serde)]
    pub template_version_id: uuid::Uuid,
    pub contents: TemplateContents,
    pub export_formats: HashMap<String, ExportFormat>
}

impl TemplateContents{
    /// Reads the template directory at `path` recursively.
    /// A top-level `.git` entry (template directories are git repositories) is not included.
    pub async fn from_path(path: PathBuf) -> tokio::io::Result<TemplateContents>{
        let contents = read_dir_skipping(path, &[".git"]).await?;

        Ok(TemplateContents{
            contents,
        })
    }

    /// Writes the template data to the specified path.
    /// If path does not exist, creates it.
    pub async fn to_file(self, dest: PathBuf) -> tokio::io::Result<()>{
        if !&dest.try_exists()? {
            create_dir_all(&dest).unwrap();
        }
        recursive_write_dir_async(dest, self.contents).await?;

        Ok(())
    }
}

pub async fn recursive_read_dir_async(path: PathBuf) -> tokio::io::Result<Vec<FileOrFolder>> {
    read_dir_skipping(path, &[]).await
}

/// Reads a directory recursively, leaving out its direct entries named in `skip`
/// (entries of subdirectories are never skipped).
#[async_recursion]
async fn read_dir_skipping(path: PathBuf, skip: &'static [&'static str]) -> tokio::io::Result<Vec<FileOrFolder>> {
    let mut contents: Vec<FileOrFolder> = Vec::new();
    let mut entries = tokio::fs::read_dir(path).await?;

    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();

        let file_name = path.file_name().and_then(OsStr::to_str).map(String::from);
        let file_name = match file_name {
            Some(fname) => fname,
            None => {
                eprintln!("Warning: skipped file because of unreadable file name.");
                continue;
            }
        };

        if skip.contains(&file_name.as_str()) {
            continue;
        }

        let metadata = entry.metadata().await?;

        if metadata.is_dir() {
            contents.push(FileOrFolder::Folder(NamedFolder {
                name: file_name,
                contents: read_dir_skipping(path, &[]).await?
            }));
        } else {
            contents.push(FileOrFolder::File(NamedFile {
                name: file_name,
                content: tokio::fs::read(path).await?
            }));
        }
    }

    Ok(contents)
}

#[async_recursion]
pub async fn recursive_write_dir_async(base_path: PathBuf, contents: Vec<FileOrFolder>) -> tokio::io::Result<()>{
    for entry in contents{
        match entry {
            FileOrFolder::File(file) => {
                let res_path = base_path.join(PathBuf::from(file.name));
                tokio::fs::write(res_path, file.content).await?;
            }
            FileOrFolder::Folder(folder) => {
                let res_path = base_path.join(PathBuf::from(folder.name));
                create_dir(&res_path)?;
                recursive_write_dir_async(res_path, folder.contents).await?;
            }
        }
    }

    Ok(())
}

#[derive(bincode::Decode, bincode::Encode, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateContents{
    pub contents: Vec<FileOrFolder>
}

#[derive(bincode::Decode, bincode::Encode, Debug, PartialEq, Serialize, Deserialize)]
pub enum FileOrFolder{
    File(NamedFile),
    Folder(NamedFolder)
}

#[derive(bincode::Decode, bincode::Encode, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamedFolder {
    pub name: String,
    pub contents: Vec<FileOrFolder>
}

#[derive(bincode::Decode, bincode::Encode, Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct NamedFile {
    pub name: String,
    pub content: Vec<u8>
}

#[derive(bincode::Decode, bincode::Encode, Debug)]
pub enum CommunicationError{
    /// Received an unexpected message
    UnexpectedMessageType,
    /// template_id and/or template_version_id doesn't match requested one
    WrongTemplateDataSend,
}

#[derive(Default, Serialize, Deserialize, bincode::Decode, bincode::Encode, Clone, Debug)]
pub enum RenderingStatus{
    #[default]
    QueuedOnLocal,
    PreparingOnLocal,
    PreparedOnLocal,
    SendToRenderingServer,
    RequestingTemplate,
    TransmittingTemplate,
    QueuedOnRendering,
    Running,
    Finished(RenderingResult),
    /// Rendering result got saved on local, path to the result file (zip / single file), path to the result folder
    SavedOnLocal(PathBuf, PathBuf),
    Failed(RenderingError),
}

impl Display for RenderingError{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let str = match self {
            RenderingError::ProjectNotFound => String::from("Couldn't find project to render."),
            RenderingError::ProjectMetadataMissing => String::from("Couldn't find project metadata."),
            RenderingError::ConnectionToRenderingServerFailed => String::from("Couldn't connect to a rendering server."),
            RenderingError::TemplateNotFound => String::from("Couldn't find the projects template."),
            RenderingError::CommunicationError => String::from("Communication Error with rendering server occurred."),
            RenderingError::CouldntLoadHandlebarTemplates(log) => format!("Couldn't register Template: {}", log),
            RenderingError::HandlebarsRenderingFailed(log) => format!("Couldn't render Template: {}", log),
            RenderingError::MissingExpectedFileToKeep(filename, log) => format!("Couldn't find the expected file {} after rendering: {}", filename, log),
            RenderingError::VivliostyleRenderingFailed(log) => format!("Couldn't render PDF with vivliostyle: {}", log),
            RenderingError::WeasyprintRenderingFailed(log) => format!("Couldn't render PDF with weasyprint: {}", log),
            RenderingError::PandocConversionFailed(log) => format!("Couldn't convert with pandoc: {}", log),
            RenderingError::NoResultFiles => String::from("No file was transmitted. Check your templates export steps."),
            RenderingError::Other(other) => format!("Error occured: {}", other)
        };
        write!(f, "{}", str)
    }
}

#[derive(Clone, bincode::Encode, bincode::Decode, Serialize, Deserialize, Debug)]
pub struct RenderingResult{
    pub files: Vec<NamedFile>
}

#[derive(Serialize, Deserialize, bincode::Decode, bincode::Encode, Clone, Debug)]
pub enum RenderingError{
    ProjectNotFound,
    ProjectMetadataMissing,
    ConnectionToRenderingServerFailed,
    TemplateNotFound,
    CommunicationError,
    CouldntLoadHandlebarTemplates(String),
    /// Handlebars didn't run successfully, String contains the rendering log
    HandlebarsRenderingFailed(String),
    /// A file that should be present is missing after export step. (String, String) -> (Filepath, RenderingLog)
    MissingExpectedFileToKeep(String, String),
    /// Vivliostyle didn't run sucessfully, String contains the rendering log
    VivliostyleRenderingFailed(String),
    /// Weasyprint didn't run sucessfully, String contains the rendering log
    WeasyprintRenderingFailed(String),
    /// Pandoc didn't run successsfully, String contains the rendering log
    PandocConversionFailed(String),
    NoResultFiles,
    Other(String)
}

#[derive(bincode::Decode, bincode::Encode, Serialize, Deserialize)]
pub struct RenderingRequest{
    /// Random uuid to identify the rendering request
    #[bincode(with_serde)]
    pub request_id: uuid::Uuid,
    /// All contents & metadata of the project as [PreparedProject]
    pub prepared_project: PreparedProject,
    /// Contains files uploaded to the project, especially images from image blocks
    pub project_uploaded_files: FilesOnMemoryOrHarddrive,
    /// id of the template the project uses
    #[bincode(with_serde)]
    pub template_id: uuid::Uuid,
    /// id of the version of the template
    #[bincode(with_serde)]
    pub template_version_id: uuid::Uuid,
    /// Export format names to render
    pub export_formats: Vec<String>
}

/// Request to render a project of a v2 template
#[derive(bincode::Decode, bincode::Encode)]
pub struct RenderingRequestV2{
    /// Random uuid to identify the rendering request
    #[bincode(with_serde)]
    pub request_id: uuid::Uuid,
    /// Context of the Handlebars templates: a [`projects::PreparedProjectV2`] as JSON
    pub context: String,
    /// Contains files uploaded to the project, especially images from image blocks
    pub project_uploaded_files: FilesOnMemoryOrHarddrive,
    /// id of the template the project uses
    #[bincode(with_serde)]
    pub template_id: uuid::Uuid,
    /// id of the version of the template
    #[bincode(with_serde)]
    pub template_version_id: uuid::Uuid,
    /// Export format names to render
    pub export_formats: Vec<String>
}

impl RenderingRequestV2 {
    /// The context as JSON value, for rendering
    pub fn context_value(&self) -> serde_json::Result<serde_json::Value> {
        serde_json::from_str(&self.context)
    }
}

#[derive(bincode::Decode, bincode::Encode, Serialize, Deserialize)]
pub enum FilesOnMemoryOrHarddrive{
    /// Contains the files directly
    Memory(Vec<FileOrFolder>),
    /// Contains a path to the folder with the files
    Harddrive(PathBuf)
}

#[derive(bincode::Decode, bincode::Encode)]
pub struct TemplateDataRequest{
    #[bincode(with_serde)]
    pub template_id: uuid::Uuid,
    #[bincode(with_serde)]
    pub template_version_id: uuid::Uuid,
}

/// Tries to read a message from a TcpStream
/// First reads the length of the message as u64, then reads the next bytes (based on the length)
/// Tries to decode the read bytes via bincode into a Message
/// It waits up to 10 minutes until the connection is cancelled
pub async fn read_message(socket: &mut TlsStream<TcpStream>) -> Result<Message, ()>{
    let timeout = Duration::from_secs(600);
    // Read length of message

    let read_future = socket.read_u64();
    let len = match time::timeout(timeout, read_future).await{
        Ok(Ok(len)) => len as usize,
        Ok(Err(e)) => {
            eprintln!("Failed to read msg length, {}", e);
            return Err(())
        },
        Err(_) => {
            eprintln!("Read operation timed out.");
            return Err(())
        }
    };

    // Read message into buffer
    let mut buf = vec![0; len];

    let read_future = socket.read_exact(&mut buf);
    match time::timeout(timeout, read_future).await{
        Ok(Err(e)) => {
            eprintln!("Couldn't read into buffer: {}", e);
            return Err(());
        },
        Err(_) => {
            eprintln!("Read operation timed out.");
            return Err(())
        }
        _ => {}
    }

    let msg : Message = match bincode::decode_from_slice(&buf, bincode::config::standard()){
        Ok((msg, _)) => msg,
        Err(e) => {
            eprintln!("Couldn't decode Message with bincode: {}", e);
            return Err(())
        }
    };

    Ok(msg)
}

/// Tries to send a specified message via the TcpStream
/// First sends the length of the (bincode) encoded message as u64, then sends the encoded message struct
pub async fn send_message(socket: &mut TlsStream<TcpStream>, message: Message) -> Result<(), ()>{
    let encoded_msg = match bincode::encode_to_vec(message, bincode::config::standard()){
        Ok(msg) => msg,
        Err(e) => {
            eprintln!("Couldn't encode Message with bincode: {}", e);
            return Err(())
        }
    };
    let len = encoded_msg.len() as u64;

    // Send length via socket:
    if let Err(e) = socket.write_u64(len).await{
        eprintln!("Couldn't send message length: {}", e);
        return Err(())
    };

    if let Err(e) = socket.write_all(&encoded_msg[..]).await{
        eprintln!("Couldn't send message: {}", e);
        return Err(())
    }

    if let Err(e) = socket.flush().await{
        eprintln!("Couldn't flush socket: {}", e);
        return Err(())
    }

    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn names(contents: &[FileOrFolder]) -> Vec<String> {
        let mut names: Vec<String> = contents.iter().map(|entry| match entry {
            FileOrFolder::File(f) => f.name.clone(),
            FileOrFolder::Folder(f) => f.name.clone(),
        }).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn from_path_skips_top_level_git_only() {
        let dir = std::env::temp_dir().join(format!("vb-exchange-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join(".git/objects")).unwrap();
        std::fs::create_dir_all(dir.join("assets/.git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref").unwrap();
        std::fs::write(dir.join("template.json"), "{}").unwrap();

        let template = TemplateContents::from_path(dir.clone()).await.unwrap();
        assert_eq!(names(&template.contents), vec!["assets", "template.json"]);
        let Some(FileOrFolder::Folder(assets)) = template.contents.iter().find(|e| matches!(e, FileOrFolder::Folder(f) if f.name == "assets")) else { panic!() };
        assert_eq!(names(&assets.contents), vec![".git"]);

        // the unfiltered reader still includes everything
        let all = recursive_read_dir_async(dir.clone()).await.unwrap();
        assert_eq!(names(&all), vec![".git", "assets", "template.json"]);

        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod rendering_request_v2_tests {
    use super::*;

    fn encode(message: &Message) -> Vec<u8> {
        bincode::encode_to_vec(message, bincode::config::standard()).unwrap()
    }

    #[test]
    fn existing_variants_keep_their_index() {
        // bincode encodes the variant index first, older peers must still understand these
        assert_eq!(encode(&Message::UnexpectedError(String::new()))[0], 5);
        let request = Message::RenderingRequestV2(RenderingRequestV2 {
            request_id: uuid::Uuid::new_v4(),
            context: r#"{"views":{}}"#.to_string(),
            project_uploaded_files: FilesOnMemoryOrHarddrive::Memory(vec![]),
            template_id: uuid::Uuid::new_v4(),
            template_version_id: uuid::Uuid::new_v4(),
            export_formats: vec!["pdf".to_string()],
        });
        let bytes = encode(&request);
        assert_eq!(bytes[0], 6);
        let (decoded, _): (Message, _) =
            bincode::decode_from_slice(&bytes, bincode::config::standard()).unwrap();
        let Message::RenderingRequestV2(decoded) = decoded else {
            panic!("decoded another variant")
        };
        assert_eq!(decoded.context_value().unwrap(), serde_json::json!({"views": {}}));
        assert_eq!(decoded.export_formats, vec!["pdf".to_string()]);
    }

    #[test]
    fn sections_serialize_values_next_to_structure() {
        use projects::*;
        let id = uuid::Uuid::nil();
        let section = PreparedSectionV2 {
            id,
            view: "chapter".to_string(),
            values: PreparedValues::from([
                ("title".to_string(), PreparedValue::Text("One".to_string())),
                ("pages".to_string(), PreparedValue::Int(3)),
                (
                    "authors".to_string(),
                    PreparedValue::Persons(vec![PersonOrString::NameString("Ada".to_string())]),
                ),
            ]),
            sub: HashMap::new(),
            children: vec![],
        };
        assert_eq!(
            serde_json::to_value(&section).unwrap(),
            serde_json::json!({
                "id": id, "view": "chapter", "title": "One", "pages": 3,
                "authors": [{"NameString": "Ada"}], "sub": {}, "children": []
            })
        );
    }
}
