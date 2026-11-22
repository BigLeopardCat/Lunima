import Markdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

export default function ChatMarkdown({ text }: { text: string }) {
  return <Markdown remarkPlugins={[remarkGfm]} skipHtml components={{
    img: ({ alt }) => <span>{alt}</span>,
    a: ({ href, children }) => href && /^https?:\/\//i.test(href)
      ? <a href={href} target="_blank" rel="noreferrer">{children}</a> : <span>{children}</span>,
  }}>{text}</Markdown>
}
